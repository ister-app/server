# ister-domain: what was ported

The database-bound services of the Java server, as free async functions with their own SQL.
Tests run against the real (Flyway-migrated) schema: `eval "$(rust/dev/test-services.sh)"`, then
`cargo test -p ister-domain`. Without `ISTER_TEST_DATABASE` the database tests return early.

## Conventions of this crate

- A function takes `&mut PgConnection` (a pool connection or `&mut *tx`): the caller decides what
  is one transaction. (`tokens`, `nodes`, `jobs`, `maintenance` were there before and take `&PgPool`.)
- Events are never sent from inside a service. They are pushed to an `events::Outbox`; the caller
  publishes it after the commit (`outbox.publish(&MessageSender)`) and drops it after a rollback.
- `users::Caller { external_id, jwt: Option<JwtClaims>, admin_role }` stands for Spring's
  `Authentication` (JWT login or stream token).
- `DomainError { Database, NotFound, Invalid, State }`; converts to `ister_core::HandlerError`
  (`NotFound`/`Invalid` are permanent).
- Enums stored as text have `as_str`/`parse` (`enums.rs`).

## Ported

| Java class | Module | Tests |
|---|---|---|
| `core/.../ServerEventService` | `events.rs` (`Outbox`, `Event`, `Message`) | `tests/upkeep.rs` |
| `core/.../MediaFileAnalysisEvents` | `events.rs` (`has_analysis_event`, `analysis_event`) | `tests/upkeep.rs` |
| `core/.../ScannerHelperService` | `scanner.rs` | `tests/scanner.rs` |
| `core/.../BookSeriesService` | `book_series.rs` | `tests/book_series.rs` + unit tests |
| `core/.../AlbumMergeService` | `merge.rs` (`rename_album`) | `tests/upkeep.rs` |
| `core/.../MovieMergeService` | `merge.rs` (`merge_movie_into`) | `tests/upkeep.rs` |
| `core/.../OrphanTrackCleanupService` | `orphans.rs` | `tests/upkeep.rs` |
| `core/.../ConsistencyReportService` | `consistency.rs` | `tests/upkeep.rs` |
| `core/.../PlayQueuePrefetchService` | `prefetch.rs` | `tests/upkeep.rs` |
| `database/.../ContinueWatchingService` + `ContinueWatchingRepository` natives | `continue_watching.rs` | `tests/continue_watching.rs` |
| `database/.../MediaLibraryResolver` | `media_library.rs` | `tests/library_and_progress.rs` |
| `database/.../MediaFileEpisodeService` | `media_files.rs` | `tests/library_and_progress.rs` |
| `database/.../PreTranscodeService` | `pre_transcode.rs` | `tests/library_and_progress.rs` |
| `database/.../LibraryAccessService` | `library_access.rs` (`LibraryAccess`) | `tests/accounts.rs` |
| `database/.../UserService` | `users.rs` | `tests/accounts.rs` |
| `database/.../WatchStatusService` | `watch_status.rs` | `tests/accounts.rs` |
| `database/.../BookProgressService`, `BookResumeService` | `book_progress.rs` | `tests/library_and_progress.rs` |
| `database/.../RatingService` | `ratings.rs` | `tests/accounts.rs` |
| `database/.../UserSettingsService` | `settings.rs` | `tests/accounts.rs` |
| `database/.../LibraryPreferenceService`, `SeriesPreferenceService`, `PodcastPreferenceService` | `preferences.rs` | `tests/accounts.rs` |
| `database/.../DeviceService` | `devices.rs` | `tests/accounts.rs` |
| `database/.../SavedViewService` | `saved_views.rs` | `tests/accounts.rs` |
| `PersonNames.normalize` | `text.rs` (`normalize_person_name`) | unit tests |
| JPA cascades of track / album / person / series | `removal.rs` (private) | through orphans, merge, series cleanup |

Java tests ported (same scenarios and values, against the real schema instead of mocks):
`ContinueWatchingIntegrationTest`, `ContinueWatchingServiceTest`, `ScannerHelperServiceTest`,
`BookSeriesServiceTest`, `MovieMergeServiceTest`, `OrphanTrackCleanupServiceTest`,
`PlayQueuePrefetchServiceTest`, `ServerEventServiceTest`, `BookProgressServiceTest`,
`BookResumeServiceTest`, `DeviceServiceTest`, `LibraryAccessServiceTest`,
`LibraryPreferenceServiceTest`, `SeriesPreferenceServiceTest`, `PodcastPreferenceServiceTest`,
`MediaLibraryResolverTest`, `PreTranscodeServiceTest`, `RatingServiceTest`, `SavedViewServiceTest`,
`UserServiceTest`, `UserSettingsServiceTest`, `WatchStatusServiceTest`. Where Java had one test per
enum value or per parameter (resolver, ratings), the Rust test loops over the cases in one test.
Java had no test for `AlbumMergeService`, `ConsistencyReportService` (only a controller test),
`MediaFileAnalysisEvents` and `MediaFileEpisodeService`; they got tests here so that every query
runs. "Lost the insert race" tests use two real transactions instead of a stubbed repository.

## Not ported (outside this crate's brief)

`PlayQueueService`, `PlayQueueWatchStatusRecorder`, `PlaylistService`, `PlaybackHistoryService`,
`PlaybackSharingService`, `GapPositions`, `FilterQueryService` (+ `FilterJson`), `Photo*Service`.
`StreamTokenService`, `NodeService`, job claims and maintenance runs were here already.
Of the ported classes, left out:

- `WatchStatusService`'s overloads that take an `Authentication`: the caller resolves the user
  with `users::get_or_create` and passes the id.
- `SavedViewService`'s call to `FilterQueryService.validate`: `create`/`update` take the check as a
  closure `(FilterKind, &str) -> Result<()>`, and the filter as its stored JSON text. Whoever ports
  the filter engine passes its validator.
- The scan-time callers of `EventRepublishService` and of `UnfinishedAnalysis` (other modules).

## Knowing deviations

1. **Outbox instead of `publishAfterCommit` / direct sends.** Java registers a transaction
   synchronization (or, in `PlayQueuePrefetchService`, sends at once). Here every event goes to the
   outbox and the caller publishes after commit. Queue names are those of `MessageSender.java`
   (global base name; `<base>.<directory name>` for AUDIO/EPUB/COMIC/MEDIA_FILE_FOUND and
   TRANSCODE_REQUESTED). A caller that forgets to publish loses the events.
2. **Read-only getters create the user.** Java's read-only methods call `getOrCreateUser` inside a
   read-only transaction (the insert is refused or never flushed). Here `settings::get`,
   `preferences::*`, `devices::list_for_user`, `saved_views::*` really insert an unknown JWT user.
3. **Unknown user + stream token** is `DomainError::State`; Java throws a `ClassCastException`.
4. **Injected properties are parameters**: `history_days` (`DEFAULT_HISTORY_DAYS` = 150) and
   `default_languages` (`app.ister.languages`) are passed in; `PrefetchConfig::from_config` reads
   `app.ister.server.prefetch.*` with the Java defaults.
5. **Dirty checking made explicit.** An update that changes nothing writes nothing and leaves
   `date_updated` alone (as Hibernate would). The JPQL bulk updates of the movie merge (media files,
   queue and playlist items) do not touch `date_updated`, as in Java; entity saves do.
6. **Deterministic order where Java's was unspecified**: `order by date_created, id` for the prefix
   heuristic, the re-fired series-less books and an orphan's titles; `order by id` for the files of
   an episode or queue item. `PreTranscodeCollection` holds `Vec`s in insertion order and the
   audio languages are a `BTreeSet` (Java: `Set`s).
7. **`find merged movie`** uses `position($name in path) > 0` instead of JPA `Containing` (LIKE), so
   `%` and `_` in a title are text. Java would treat them as wildcards.
8. **Case-insensitive comparison** of series names and title prefixes follows Java's
   `equalsIgnoreCase` per character (upper- then lower-case); whitespace follows
   `Character.isWhitespace`. Characters whose case mapping changes length may compare differently.
9. **`LibraryAccess` and `PlayQueuePrefetch` are structs** holding what the Spring singletons held
   in memory (the 15 s access cache, the set of already prefetched items). Both are per process,
   as in Java.
10. **Device removal** deletes the device's backup tokens with its own statement (same SQL as
    `tokens::revoke_backup_tokens`) to stay on the caller's connection.
11. **Native upserts keep `now()` / `gen_random_uuid()`** where the Java native query had them
    (continue watching, insert-if-absent of show/season/episode/series/volume); other inserts bind
    `Utc::now()` and a v4 UUID.
12. **Unique-constraint races**: show, season, episode, comic series and comic volume use
    `INSERT .. ON CONFLICT DO NOTHING` and only the inserter raises events (as the Java comments
    say). Movie, person, album, track, book, chapter and game are plain find-then-insert as in
    Java: a lost race is a `23505` database error, which converts to a retryable `HandlerError`.

## Java behaviour ported as is, though it looks like a bug

- `BookSeriesService.cleanupOrphanSeries` fails with a foreign-key violation when a user has a
  reading-direction preference (`user_series_preference`) for an orphaned series: the entity has
  no cascade for it. Pinned by `cleanup_fails_on_an_orphan_series_a_user_has_a_preference_for`.
- `MovieMergeService` moves *every* watch status of the source to the target (its comment says
  "unless the user already has one"); two rows for one user and queue item cannot collide because
  the queue item ids differ. Their `date_updated` becomes the time of the merge.
- `MediaFileAnalysisEvents` puts `mediaFile.directoryEntityId` in an audio event and the passed
  directory's id in the others; the same here.
- `OrphanTrackCleanupService` only looks at persons whose own library is the music library, so a
  library-less unused person is never cleaned up.
