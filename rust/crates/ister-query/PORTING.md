# ister-query: porting notes

The filter engine and the photo access rules, lists and changes. Java sources are in
`database/src/main/java/app/ister/core/`.

## Java class → Rust

| Java | Rust |
|---|---|
| `service/FilterQueryService` | `filter::FilterEngine` (`filter/engine.rs`); implements `ister_playback::seams::FilterQueries` |
| `FilterQueryService.supportedFields` | `filter::supported_fields` |
| `FilterQueryService.FilterScope`, `.ChunkPage` | re-used from `ister_playback::seams` (re-exported by `filter`) |
| `FilterQueryService.page` | `FilterEngine::page::<Row>` (rows) and `FilterEngine::page_ids` (ids + total) |
| `FilterQueryService.loadInOrder` | `FilterEngine::load_in_order::<Row>` |
| Spring `Pageable` / `Page` | `filter::PageRequest` / `filter::Page` |
| `filter/FilterField`, `FilterOperator`, `FilterValueType`, `FilterMatch` | `filter::{FilterField, FilterOperator, FilterValueType, FilterMatch}` |
| `filter/MediaFilter`, `FilterCondition`, `FilterKind`, `PinnedFilter`, `FilterJson` | not redefined: `ister_playback::filter` / `ister_playback::enums` |
| `service/PhotoAccessService` | `photos::access` (`Viewer` stands for Spring's `Authentication`) |
| `PhotoAlbumAssetRepository.visibleThroughAlbum` | `photos::access::visible_through_album` |
| `MediaFileRepository.findPhotoAssetIdById` | inside `photos::access::can_view_media_file` |
| `service/PhotoQueryService` | `photos::query` (`Audience` = the `user` + `allowedLibraryIds` arguments) |
| `PhotoQueryService.parseLocal` | `photos::parse_local` |
| `photos/PhotoFilter` (+ `Scope`) | `photos::{PhotoFilter, PhotoScope}` |
| `enums/PhotoAlbumRole`, `enums/PhotoKind` | `photos::{PhotoAlbumRole, PhotoKind}` |
| `service/PhotoLibraryService` | `photos::library` |
| `PhotoAssetRepository.findById/findAllById/countByPhotoRootEntityId` | `photos::store::{asset, assets, count_in_root}` |
| `PhotoRootRepository.findById/findByPhotoAlbumEntityId/findByDirectoryEntityIdOrderByName` | `photos::store::{root, roots_of_album, roots_of_directory}` |
| `PhotoAlbumRepository.findById/findVisibleTo` | `photos::store::{album, albums_visible_to}` |
| `PhotoAlbumMemberRepository.findByPhotoAlbumEntityIdAndUserEntityId/…OrderByDateCreated/…In` | `photos::store::{member, members, members_of_albums}` |
| `PhotoAlbumAssetRepository.findBy…AndPhotoAssetEntityId/…In/findByPhotoAssetEntityId/countByAlbum/findNewestAssetId` | `photos::store::{album_link, album_links, album_links_of_asset, count_by_album, newest_asset_id}` |
| `PhotoFavoriteRepository.findFavoriteIds` | `photos::store::favorite_ids` |
| `PhotoAlbumAssetRepository.insertIfAbsent`, `PhotoFavoriteRepository.insertIfAbsent/deleteBy…In` | inline in `photos::library` |

Tests: `FilterQueryServiceIntegrationTest` → `tests/filter.rs` (all eight tests, same data and
expectations, plus bounds, names and a run of every field/operator/sort of every kind);
`PhotoAccessServiceTest` → `tests/photo_access.rs`, against the database instead of mocks.
`PhotoQueryService` and `PhotoLibraryService` have no Java tests; `tests/photo_query.rs` and
`tests/photo_library.rs` are new.

## Not ported

- `PhotoController` (GraphQL): the view types (`PhotoAlbum`, `PhotoFolder`, …), `resolve(filter)`
  — which picks the default scope and **checks album access before `PhotoScope::Album` is asked
  for**; `photos::query` does not check it, as in Java — and the batch loaders. The store
  functions they need are here.
- The other methods of the photo repositories (scan, upload, purge run, geocoder:
  `findByDirectoryEntityIdAndPath`, `findPurgeable`, `findNearbyPlaceId`, `findHashesOfUser`,
  `PhotoRootRepository.insertIfAbsent`, `PhotoPlaceRepository`, `PhotoDeviceAsset…`,
  `PhotoUpload…`): they belong to the disk/worker/upload side.
- `FilterJson`: already in `ister_playback::filter`.
- The `@Transactional(readOnly = true)` of the read side: the functions run on the connection
  they are given.

## Deviations

Filter engine
- **Fields, operators and the match mode arrive as names** (`ister_playback::filter` keeps
  them as strings; in Java the enum is decided when the JSON or the GraphQL input is read). An
  unknown name is refused by the engine: `Unknown filter field X`, `Unknown filter operator X`;
  an unknown match mode gets the message of a missing one. Java fails earlier with "Stored
  filter cannot be parsed" or a GraphQL coercion error.
- `index_of` returns `Option<i32>` (`None` for Java's `-1`), as the seam asks. `null` id is not
  expressible.
- `page` cannot be generic over an entity, so it is `page::<Row>` (kind from the row type) and
  `page_ids`. `PageRequest::of` refuses a negative page and a size below one with Spring's
  messages.
- Library ids are bound as one array (`= ANY($n)`) instead of an expanded `IN (…)`.
- `IN_LAST_DAYS` with a day count that reaches before the representable time is an
  `InvalidArgument` ("Days for X reach back too far"); Java throws an unchecked
  `DateTimeException`/`ArithmeticException`.
- Value parsing is matched by hand: trimming like `String.trim()`, blank like
  `String.isBlank()`, a date strictly `YYYY-MM-DD`, an instant as RFC 3339 with a `T`. Not
  matched: `Long.parseLong` accepts non-ASCII digits, `Instant.parse` accepts years beyond four
  digits; both are refused here.
- Kept as in Java, though it looks like an oversight: `ARTIST_NAME` with `IS_SET`/`IS_NOT_SET`
  passes the operator/type check and is then refused with "Operator IS_SET does not apply here".

Photos
- **`Authentication` is `access::Viewer`** (`ister_domain` `LibraryAccess` + `Caller`); the
  library and admin questions are asked lazily, in the same places as in Java.
- The photo functions take `&mut PgConnection`, not a pool. The functions of `photos::library`
  open a transaction on it (a savepoint when it is already in one), where Java joins the
  surrounding transaction: a failure inside rolls back only that function's own work.
- `can_view_asset` follows `live_parent_id` in a loop and gives up (not visible) after 8
  parents; Java recurses without bound.
- States the schema makes impossible (a photo whose root, directory or still is gone) are
  tested with rows that exist only in memory. "An album folder whose album is gone" cannot
  exist at all: the foreign key clears `photo_album_entity_id`, and the test shows what is left
  then (nobody may delete).
- `findAllById` has no defined order; `store::assets` gives the rows in the order of the ids,
  each once, so `trash`/`restore` return their ids in the order asked.
- `query::newest(…, Integer.MAX_VALUE, …)` is also available as `query::all`.
- `PhotoScope::Album` without an album id lists nothing (Java binds a NULL, same result).
- A scope or favourite filter that needs a user and gets none is `InvalidArgument` with Java's
  message; Java throws a `NullPointerException`.
- `parse_local` refuses an unreadable value with `InvalidArgument`; Java throws
  `DateTimeParseException`. `query::month` parses `yyyy-MM` strictly (four-digit years only).
- `assign_root` on an unknown root: `NotFound("No such photo root")`; Java's exception has no
  message.
- `date_updated` is only moved when a row really changes (what Hibernate's dirty check does);
  the values are the Rust clock to the microsecond.
- `require_name` cuts at 200 UTF-16 units without splitting a surrogate pair (Java's
  `substring` can split one).
- `set_favorite(false)` returns the number of ids given saturated at `i32::MAX`.
