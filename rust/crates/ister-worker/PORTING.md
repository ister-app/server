# ister-worker: state of the port

Source: `worker/src/main/java/app/ister/worker/`. Two passes: the outside world (the metadata
providers and everything pure around them), then the handlers and schedules that write rows.

`cargo test -p ister-worker` (with `eval "$(rust/dev/test-services.sh)"`; without
`ISTER_TEST_DATABASE` every test that needs rows returns early): none of the tests reaches the
internet (wiremock on localhost, temp directories; in `testing::World` every provider a test does
not point at its stub refuses the connection).

## What a server has to do

```rust
let deps = ister_worker::WorkerDeps::from_config(&config, pool, sender, object_store_registry)?;
consumers.extend(ister_worker::listeners(&deps));      // Vec<ister_core::messaging::Listener>
ister_worker::schedule(&deps, &mut scheduler)?;         // three cron jobs
ister_worker::at_startup(&deps).await?;                 // continue-watching backfill, once
```

| Handler | Queue(s) | Consumers |
| --- | --- | --- |
| `MovieFoundHandler` | `app.ister.server.MovieFound` | `spring.rabbitmq.listener.simple.concurrency` (3) |
| `ShowFoundHandler` | `app.ister.server.ShowFound` | same |
| `EpisodeFoundHandler` | `app.ister.server.EpisodeFound` | same |
| `PersonFoundHandler` | `app.ister.server.PersonFound` | same |
| `AlbumFoundHandler` | `app.ister.server.AlbumFound` | same |
| `BookFoundHandler` | `app.ister.server.BookFound` | same |
| `ComicSeriesFoundHandler` | `app.ister.server.ComicSeriesFound` | same |
| `GameFoundHandler` | `app.ister.server.GameFound` + `.GameFound.<own directory>` … + `.GameFound.<cache directory>` | same |
| `PhotoPlaceLookupHandler` | `app.ister.server.PhotoPlaceLookup` | same |
| `PodcastRefreshHandler` | `app.ister.server.PodcastRefreshRequested` | same |
| `AnalyzeDataHandler` | `app.ister.server.AnalyzeData` | same |
| `MetadataBackfillHandler` | `app.ister.server.MetadataBackfillRequested` | same |
| `ContinueWatchingRebuildHandler` | `app.ister.server.ContinueWatchingRebuildRequested` | same |

| Schedule | When | Claim |
| --- | --- | --- |
| pre-transcode (`handlers::schedules::pre_transcode`) | `5 */15 * * * *` | none (one message per own directory) |
| podcast refresh (`handlers::schedules::podcast_refreshes`) | `app.ister.worker.podcast.refresh-cron` | `podcast-refresh`, `refresh-min-interval-minutes` |
| continue-watching rebuild (`handlers::continue_watching::schedule_rebuilds`) | `app.ister.server.continue-watching.rebuild-cron` | `continue-watching-rebuild`, 20 h |
| continue-watching backfill (`backfill_when_empty`, through `at_startup`) | once at start, while the table is empty | the same claim |

Every handler has a `run(&message) -> Result<Events, HandlerError>` that does the work up to and
including its commit and returns what is to be published; `Handler::handle` publishes that. The
tests call `run` and look at the rows and at `Events::sent::<T>()`.

## Ported

| Java class | Rust |
| --- | --- |
| `http/MetadataRestClients` | `src/http.rs` (`json_client`, `client`, `USER_AGENT`, `encode`, `expand`, `get_json`) |
| `http/RequestPacer` | `src/http.rs` (`RequestPacer`) |
| `clients/TmdbClient` | `src/tmdb/client.rs` (`TmdbClient`, exactly the endpoints in use) + `src/tmdb/model.rs` |
| `clients/TmdbRateLimiter` | `src/tmdb/rate_limit.rs` |
| `config/TmdbClientConfig`, `config/TmdbRetryInterceptor` | `src/tmdb/client.rs` (bearer token, timeouts, 4 attempts, backoff, `Retry-After`) |
| `config/PodcastProperties`, `PretranscodeProperties`, `WorkerDiskConfig`, and every `@Value` of the ported services | `src/config.rs` (`WorkerConfig::from_config`), same keys and defaults |
| `events/tmdbmetadata/TmdbResultSelector` | `src/tmdb/selector.rs` |
| `events/tmdbmetadata/TmdbLanguageFallback`, `TmdbFieldUtil` | `src/tmdb/fallback.rs` |
| `events/tmdbmetadata/TmdbSearchService` | `src/tmdb/search.rs` |
| `events/tmdbmetadata/MovieMetadata`, `ShowMetadata`, `EpisodeMetadata`, `TMDBResult` | `src/tmdb/metadata.rs` (`TmdbMetadata`, `TmdbResult`) |
| `events/tmdbmetadata/TmdbExtrasService` | `src/tmdb/extras.rs` |
| `events/tmdbmetadata/CreditsService` (the TMDB side) | `src/tmdb/credits.rs` (`for_movie`, `for_show`, `for_episode` give `CastCredit`s) |
| `events/tmdbmetadata/PersonLookupService` (the TMDB side) | `src/tmdb/credits.rs` (`birth_year`, `ProfileImage`) |
| `events/tmdbmetadata/TmdbImageBase` | `src/tmdb/mod.rs` |
| `events/tmdbmetadata/ImageDownload` | `src/image_download.rs` |
| `events/tmdbmetadata/ImageSave` (the IMAGE_FOUND message) | `src/events.rs` (`image_found`, `StoredImage`) |
| `artwork/TmdbArtworkProvider` (candidates and URLs) | `src/tmdb/artwork.rs` |
| `events/common/FoundEventDispatcher` | `src/events.rs` (functions that push into an `Outbox`) |
| `events/musicbrainz/MusicBrainzService` | `src/musicbrainz.rs` |
| `events/openlibrary/OpenLibraryService` | `src/openlibrary.rs` |
| `events/wikipedia/WikipediaService` | `src/wikipedia.rs` |
| `events/wikipedia/WikidataBookSeriesService` | `src/wikidata_book_series.rs` |
| `events/comicseriesfound/ComicSeriesMetadataProvider`, `WikipediaComicSeriesProvider` | `src/comic_series.rs` |
| `events/podcast/RssFeedParser` | `src/podcast/rss.rs` |
| pure parts of `HandlePodcastRefreshRequested`, `PodcastRefreshScheduler` | `src/podcast/rss.rs` (`new_items`, `Item::released`, `iso3_language`, `feed_source_uri`, `refresh_due`) |
| `events/gamefound/ParamSfoParser` | `src/game/param_sfo.rs` |
| `core GameSavePaths` (JSON of the save paths) | `src/game/save_paths.rs` |
| `events/gamefound/LudusaviManifestService` | `src/game/ludusavi.rs` (cache through the `ManifestStore` trait) |
| `events/gamefound/SteamGameMetadataProvider`, `GameArtwork` | `src/game/steam.rs` (`SteamArtwork::plan`, `artwork_present`, `PlannedDownload`) |
| `events/photoplace/PhotonReverseGeocoder` | `src/photoplace.rs` |
| `config/QueueConfig`, `config/WorkerQueueNamingConfig` | `src/wiring.rs` (`listeners`, `game_found_queues`; the queues are declared by the consumers) |
| every injected repository, service and property of the handlers | `src/deps.rs` (`WorkerDeps`, `ContinueWatchingConfig`) |
| `events/tmdbmetadata/ImageDownloadService`, `ImageSave` | `src/images.rs` (`ImageSaver`, `NewImage`, `ImageError`) |
| `ServerEventService` as the handlers use it, `publishAfterCommit` | `src/outbox.rs` (`Events`) |
| the metadata / image / directory repository methods several handlers share | `src/store.rs` |
| `events/tmdbmetadata/MetadataSave`, `CreditsService` (rows), `PersonLookupService` (rows), `TmdbExtrasService` (rows), `TmdbArtworkProvider` (id lookups) | `src/handlers/tmdb_store.rs` |
| `events/moviefound/MovieFoundHandle` | `src/handlers/movie_found.rs` |
| `events/showfound/HandleShowFound` | `src/handlers/show_found.rs` |
| `events/episodefound/HandleEpisodeFound` | `src/handlers/episode_found.rs` |
| `events/personfound/HandlePersonFound` | `src/handlers/person_found.rs` |
| `events/albumfound/HandleAlbumFound` | `src/handlers/album_found.rs` |
| `events/bookfound/HandleBookFound` | `src/handlers/book_found.rs` |
| `events/comicseriesfound/HandleComicSeriesFound` | `src/handlers/comic_series_found.rs` |
| `events/gamefound/HandleGameFound`, `SteamGameMetadataProvider` (rows, after-commit downloads) | `src/handlers/game_found.rs` |
| `LudusaviManifestService`'s use of the cache store | `src/game/manifest_cache.rs` (`CacheManifestStore`) |
| `events/photoplace/HandlePhotoPlaceLookup` | `src/handlers/photo_place_lookup.rs` |
| `events/podcast/HandlePodcastRefreshRequested` | `src/handlers/podcast_refresh.rs` |
| `events/analyzedata/AnalyzeDataHandle` | `src/handlers/analyze_data.rs` |
| `events/metadatabackfill/MetadataBackfillHandle`, `MetadataBackfillService` | `src/handlers/metadata_backfill.rs` (`Step`, one public function per step) |
| `events/continuewatching/HandleContinueWatchingRebuildRequested`, `ContinueWatchingRebuildScheduler` | `src/handlers/continue_watching.rs` |
| `PreTranscodeScheduler`, `events/podcast/PodcastRefreshScheduler` | `src/handlers/schedules.rs` |

Besides these: `src/error.rs` (`ProviderError`, and its mapping to `ister_core::HandlerError`),
`src/language.rs` (ISO 639-1 to 639-3, what `Locale.getISO3Language` gave), `src/metadata_source.rs`.

## Not ported

- `GameMetadataProvider` as an interface: Steam's artwork is the only provider and is called
  directly. With it went the two `HandleGameFoundTest` cases that mock a provider which changes
  the entity (`romUses…SavesOnlyWhenTheProviderChangedSomething`,
  `providerChangeIsSavedTogetherWithTheManifestResult`).
- The "wrong event type is refused" and "listener calls handle" test of every handler class: the
  check lives in `ister_core`'s dispatch, which has its own tests. `handles()` is asserted here.
- `MetadataRestClientsTest`'s reflection check (replaced by a test of the behaviour).
- `HandlePodcastEpisodeDownloadRequested` is a class of the Java `disk` module and belongs to
  `ister-disk`; this crate only sends its request.
- No test runs a handler through a real broker: `Handler::handle` is `run` followed by
  `Events::publish`, and the broker rules are tested in `ister-core/tests/messaging.rs`.

## Knowing deviations

TMDB and the foundation:

1. (Withdrawn: a final 429 and a 503 from TMDB are an ordinary `ProviderError::Status`, as in Java.)
2. A TMDB answer that cannot be read is `ProviderError::Parse` (`Permanent`).
3. The TMDB client also sends a `User-Agent` and `Accept: application/json`.
4. An episode without `episode_number` keeps its name; Java threw a NullPointerException.
5. An unknown two-letter language is `ProviderError::Language`; Java threw `MissingResourceException`.
6. An artwork candidate without `file_path` is left out; Java put a null in the list.
7. "An interrupt stops the retries" has no counterpart: dropping the future ends the wait.
8. The ISO 639 table lives here because no shared crate has one.
9. Null arguments do not exist for `&str`; the null cases of the Java tests are ported as `""` or `None`.

MusicBrainz, Open Library, Wikipedia:

10. A JSON field of the wrong type counts as absent; Java threw `ClassCastException`, which failed the handler.
11. Series ordinals take plain decimals only (no `NaN`, `Infinity`, hex floats, `f`/`d` suffix); years are ASCII digits only.
12. A JSON double where an id or year is expected is truncated; extreme magnitudes saturate instead of wrapping.
13. `ProviderError::Busy` carries the message only, not the HTTP error as its cause.
14. Redirect behaviour is reqwest's; what the JDK client did was not compared.

Podcast:

15. Feed encodings: UTF-8, UTF-16 with BOM, ISO-8859-1, US-ASCII, windows-1252. Another declared encoding is a failed parse (Xerces would read it); `encoding_rs` would close that.
16. roxmltree instead of Xerces: edge differences (XML 1.1). Both refuse a DOCTYPE.
17. Dates: a leading sign on a number and `+HH:MM:SS` offsets are not read. Durations: no hex floats.
18. `iso3_language("en_US")` gives `eng`; `Locale.forLanguageTag` gave nothing.
19. reqwest sends `Accept: */*`; the Java client sent no `Accept`.
20. `Feed.notModified` became the `Fetched` enum.

Games and geocoder:

21. Ludusavi YAML is read as YAML 1.2: an unquoted `Yes`/`No`/`On`/`Off` is a string (SnakeYAML: a boolean), merge keys are not applied. Aliases apply in document order (Java: `HashMap` order).
22. A manifest load that is cancelled puts the previous index back.
23. `GameSavePaths::from_json`: an element without a path, or a number where a string is expected, gives an empty list; the literal `null` gives an empty list.
24. The manifest reaches the cache store through the `ManifestStore` trait (`CacheManifestStore`), so the Ludusavi tests need no database.
25. Geocoder: `new` gives `None` without a URL (Java: NullPointerException at the first call); `%.6f` can differ in the last digit on an exact tie; a character cut in half by a length limit is dropped whole.

Handlers and schedules:

26. **No provider call and no download inside a transaction.** The Java handlers are
    `@Transactional` around everything (or open their `TransactionTemplate` around the provider
    calls). Here every handler reads on the pool, asks its providers, downloads its images into
    the cache, and only then opens one transaction for its writes. The rows and events that come
    out are the same; what differs is what a failure leaves behind: nothing is written when a
    provider or an image fails, and an image that was downloaded before a failed transaction
    stays in the cache unreferenced (as after a Java rollback) without its `IMAGE_FOUND`.
27. **Every event is published after the commit** (`Events`). Java sent `IMAGE_FOUND` and the
    search-index events of most handlers at once, inside the transaction.
28. **A message without its id is `HandlerError::Permanent`**; Java failed on the null and retried.
    So is a library that does not exist in `ANALYZE_DATA` (Java: `orElseThrow`, three attempts). A
    show or episode that does not exist stays an ordinary failure, as in Java.
29. TMDB: the twin of a movie is decided on the first language's answer and the other languages
    are then not asked; the merge runs in its own transaction. Each TMDB person is resolved once
    per run (one birth-year call, one portrait) where Java repeated the lookup per role. A cast
    member without a name and without an existing person is left out (Java: NOT NULL violation,
    the whole event dead-lettered). The credits of one item get `date_created` a microsecond
    apart, in cast order. A TMDB id that does not fit the `int` column is `Permanent`.
30. Dirty checking made explicit: a row is only updated when a column changed (movie, show,
    episode, game, the book's `openlibrary://` and `wikidata://` rows), so `date_updated` stays.
31. Book: Open Library and Wikidata are both asked before anything is written (Java wrote the
    Open Library row first). ISBNs go out in the order of the files' paths.
32. Podcast refresh: the advisory lock is a session lock (`pg_try_advisory_lock`, same two keys
    as Java's `pg_try_advisory_xact_lock`, so both implementations exclude each other) on a
    connection of its own that holds no transaction during the fetch; it is released explicitly
    and the connection is closed afterwards, which costs one connection per refresh. The
    auto-download candidates are one statement. "A node with a library directory" counts the
    owner of a local directory as well as the nodes attached to an S3 one.
33. Game: the changed columns are one `UPDATE`; an image row of an unknown type counts as
    artwork. Steam's downloads run after that write has committed.
34. Photo place: "the same place" picks the oldest match; the place insert and the photo update
    are two short transactions, as in Java.
35. Backfill: the Java queries that loaded entities and filtered in memory are set-based SQL.
    `MetadataBackfillHandler::handle` publishes after every step (Java sent at once), so a failure
    in a later step does not take back what earlier steps sent.
36. Orders that Java left to the database are fixed: fan-out ids by `date_created, id`, tracks
    by `disc_number, number, id`, episodes by `number, id`, media files by `id`, the "first"
    existing metadata row by `date_created, id`, node names alphabetical.
37. `SearchEntityType` events raised by a domain service (`book_series`) inside a handler are
    taken over into the handler's `Events` (`Events::absorb`) and leave with the rest.

## Java behaviour that looks like a bug, kept as it is

- An empty date string from TMDB (`""` for an unknown date) makes the metadata fetch of that title fail (Java: `DateTimeParseException`; here `ProviderError::Parse`, so `Permanent`).
- Wikidata: a BC date (`-0050-…`) is read as year 50.
- Ludusavi: while one lookup loads the manifest, every other lookup matches nothing, and an unchanged game is never enriched again.
- RSS: a blank `itunes:image` before a plain `<image>` leaves the channel without a cover; only the first `<description>` counts; a wrong weekday makes the date null and a two-digit year is taken literally; `1:02:03:04` is not read as days; the cap takes the first 500 items in document order, not the newest.
- `OpenLibraryServiceTest.authorWithoutUsefulDataReturnsEmpty` sets an expectation that is never asked for; the Rust test asserts that it stays unasked.

## Not verified

- No handler was run against a real RabbitMQ, and nothing was run next to a Java node: that the
  two exclude each other on the podcast lock is tested with a hand-taken `xact` lock only.
- A real two-connection race for the creation of a TMDB person is not run; the unique-index
  refusal is provoked deterministically.
- Wikidata book-series hits go through `run` only for the miss; hits are tested from hand-built
  findings.
- The activity reports (`ister_core::activity`) are made but not asserted.
- The crons are registered (`wiring` test) but no test waits for one to fire.

## Left to tidy

- The whitespace helper (`Character.isWhitespace` rules) exists three times (`podcast/rss.rs`,
  `game/param_sfo.rs`, `photoplace.rs`) and once in `musicbrainz.rs`; one shared copy would do.
