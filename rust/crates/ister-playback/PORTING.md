# ister-playback: state of the port

Java source: `database/src/main/java/app/ister/core/service/`. 251 tests, all against the real
schema (`cargo test -p ister-playback` with `rust/dev/test-services.sh`).

## Ported

| Java | Here | Tests |
|---|---|---|
| `PlayQueueService` | `src/play_queue/mod.rs` (`get`, `check_follow_access`, `create`, `update`, `move_item`, `remove_item`, `add_item`, `add_album`) | `tests/play_queue_core.rs` (47), `tests/play_queue_edit.rs` (67), `tests/follow.rs` (7) |
| the native/derived queries of `EpisodeRepository`, `TrackRepository`, `MovieRepository`, `ChapterRepository`, `PodcastEpisodeRepository`, `PlaylistItemRepository` that fill a queue | `src/play_queue/source.rs` | through the above |
| `PlayQueueWatchStatusRecorder` | `src/watch_status.rs` | `tests/follow.rs` (3), `tests/play_queue_*.rs` |
| `GapPositions`, `Positioned` | `src/gap.rs` | `tests/gap.rs` (10, new: Java has no test class) |
| `PlaylistService` | `src/playlist.rs` | `tests/playlist.rs` (62) |
| `PlaylistPersistenceIntegrationTest` | | `tests/playlist.rs` (4) |
| `PlaybackHistoryService` | `src/history.rs` | `tests/history.rs` (38) |
| `PlaybackSharingService` | `src/sharing.rs` (`PlaybackSharing`) | `tests/sharing.rs` (10) |
| `FilterJson`, `MediaFilter`, `FilterCondition`, `PinnedFilter` (the stored JSON only) | `src/filter.rs` | unit tests there (2) |
| enums `PlayQueueSourceType`, `RankKind`, `FollowResult`, `SharingScope`, `SharingCapability`, `PlaylistType`, `TrackHistoryScope`, `SortingEnum`, `SortingOrder`, `LibraryType`, `FilterKind` | `src/enums.rs` | |
| `MediaFileEpisodeService` (`filesForEpisode`, `segmentFor`), as far as playback needs it | `src/media.rs` (crate-private) | through the heartbeat tests |

The Mockito tests became tests on rows: where Java stubs a repository, the test makes the rows
that give the real SQL the same answer. A `verify(never())` without anything to observe was
dropped; where there is something to observe (no rows written, the row unchanged including
`date_updated`, the filter engine not asked) that is asserted instead.

## Not ported

- `FilterQueryService` (the filter engine), `SavedViewService`, `PodcastPreferenceService`,
  `LibraryAccessService`, `MediaLibraryResolver`, `WatchStatusService`, `ContinueWatchingService`,
  `UserService`: seams, see below.
- What the API layer does with these tables itself: `PlaybackSharingController` (writing
  `user_sharing_settings`, `user_sharing_grant`, `play_queue_control_grant`, the queue's
  `control_scope_override`), the prefetch of the next item and the playback commands
  (`PlayQueueController`, `PlaybackCommandController`): none of the six classes sends a message.
- `PlayQueueItemRepository.moveMovie` / `findByTrackEntityId` and the same two of
  `PlaylistItemRepository`: used by `MovieMergeService` and `OrphanTrackCleanupService`.
- `FilterField`, `FilterOperator`, `FilterMatch`, `FilterValueType` as enums: they belong to
  the filter engine.
- The `*ControllerTest` classes in `api/`: they test the controllers. No `*IntegrationTest` in
  `server/` or `api/` exercises these services (the matches there are HLS playlists and the
  now-playing status).

## Seams to wire (`src/seams.rs`, bundled in `Seams`)

Every call gets the connection of the running transaction.

| Trait | Java | Used for |
|---|---|---|
| `LibraryAccess` | `LibraryAccessService.canAccess`, `allowedLibraryIdsForUser` | access to a queue's source, per-chunk library scope, playlist creation |
| `MediaLibraries` | `MediaLibraryResolver.ofSource` | the library of a queue's source |
| `FilterQueries` | `FilterQueryService.validate`, `chunkIds`, `indexOf` | filter queues, smart playlists, their covers |
| `SavedViews` | `SavedViewService.ownedView` | a filter queue from a saved view |
| `PodcastPreferences` | `PodcastPreferenceService.getEpisodeOrder` | the order frozen onto a podcast queue |
| `WatchStatuses` | `WatchStatusService.getOrCreate*` | the row a heartbeat or "mark played" writes to |
| `ContinueWatching` | `ContinueWatchingService.onWatchStatusChanged`, `rebuildForUser` | called in the transaction of every watch-status write here (heartbeat, `mark_played`) and after `delete_watch_status` |
| `Caller` (a struct, not a trait) | `UserService.getOrCreateUser(authentication)` | the edge resolves the user (id, external id, admin) before it calls in |

`tests/common/mod.rs` has working stand-ins (`DbAccess`, `DbLibraries`, `DbSavedViews`,
`DbPodcastPreferences`, `DbWatchStatuses`) that show what each must do; the filter engine and the
continue-watching list are recording fakes there.

## Knowing deviations

- **Hibernate's flush is a `save` that writes what differs.** A queue or playlist is loaded,
  changed in memory and written back: the row only when a column changed (then `date_updated`
  moves), new items inserted, moved items updated, removed items deleted (orphan removal). A
  playlist's items are deleted before the playlist (the schema would cascade too). Ids are v4
  and made when the item is built, not at the insert.
- **Stamps come from the application clock**, as Spring's auditing does, cut to microseconds so
  that a value compared with a stored one is the same value. A queue's `date_created` (the
  moment its ranking or filter is frozen at) is taken when the queue is built; Java takes it at
  the first save, a few statements later in the same transaction. The early save Java does for
  that reason is not needed and not done.
- **A heartbeat or "mark played" that changes nothing writes nothing** (Hibernate's dirty check):
  a paused player does not move a watch status's `date_updated`. The continue-watching hook is
  called either way, as in Java.
- **The `…InLibraries` twin of each artist query is one query** with a nullable array
  (`$n::uuid[] IS NULL OR a.library_entity_id = ANY($n)`); an empty set of libraries asks
  nothing, as in Java.
- **Finding the start item reads ids only**, and with `id` as the last sort key (Java sorts
  shows, albums and books without it there, while the chunk queries do have it).
- **Items with equal positions** come back ordered by id (`@OrderBy("position ASC")` leaves it open).
- **Followers of a heartbeat are a slice**, written in its order after the owner; Java iterates a set.
- **Filter fields and operators are text** in `MediaFilter`; an unknown one fails in the engine's
  `validate`, not while the stored JSON is read.
- **A media file without a duration** (`NULL`) counts as 0, "unknown"; Hibernate would fail to
  load it into a `long`.
- **A queue item whose media column is empty** is skipped by the recorder; Java would throw on
  `findById(null)`.
- **The playlist name**: blank is Rust's Unicode `trim()`, Java's is `isBlank()`; the stored name
  is trimmed as Java's `trim()` does (everything up to U+0020).
- `FilterQueries::index_of` answers `None` where Java answers -1.
- Added for callers that had the repository in Java: `playlist::items`, `item_count`,
  `media_ids_ordered`, `media_ids_shuffled`, `sharing::grantee_ids`, `session_grantee_ids`.

## Java behaviour kept as it is

- Adding a queue item "after" an item of an empty queue is accepted, whatever the after-id, and
  lands at 1000.
- The refusal for an unknown after-item says "After-item not in queue" for playlists too.
- "A ALBUM filter cannot be played directly…".
- `update` is for the owner only, also when the caller may remote-control the session.
