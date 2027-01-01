# ister-storage: what was ported

Java source: `core/src/main/java/app/ister/core/storage/*`, three classes of `core/.../config/`
and two of `core/.../utils/`. Tests: `core/src/test/java/app/ister/core/storage/*` and
`core/.../utils/{LibraryPathValidator,SafeFilename}Test`.

## Ported

| Java | Rust |
|---|---|
| `storage/ObjectStore` (+ `Listing`, `UploadedPart`) | `object_store::{ObjectStore, Listing, UploadedPart}` |
| `storage/ObjectRef`, `ObjectStat`, `RangedObject` | `object_store::{ObjectRef, ObjectStat, RangedObject}` |
| `storage/S3ObjectStore` (+ `RangeNotSatisfiableException`) | `s3::S3ObjectStore`, `StorageError::RangeNotSatisfiable` |
| `storage/ObjectStoreRegistry` | `registry::ObjectStoreRegistry` |
| `storage/FileAccess` | `file_access::FileAccess` |
| `storage/LocalCopy` (+ `Handle`) | `local_copy::{LocalCopy, Handle}` |
| `storage/CacheStore`, `LocalCacheStore`, `S3CacheStore` | `cache::{CacheStore, LocalCacheStore, S3CacheStore}` |
| `storage/CacheDirectoryResolver` | `cache::CacheDirectoryResolver` |
| `storage/LibraryWriteStore` (+ `Staged`, `STAGING_DIR`) | `library_write::{LibraryWriteStore, Staged, STAGING_DIR}` |
| `storage/LocalLibraryWriteStore`, `S3LibraryWriteStore` | `library_write::{LocalLibraryWriteStore, S3LibraryWriteStore}` |
| `storage/LibraryWriteStoreResolver` | `library_write::LibraryWriteStoreResolver` |
| `storage/TmpStore`, `S3TmpStore`, `TmpStoreProvider` | `tmp::{TmpStore, S3TmpStore, TmpStoreProvider}` |
| `storage/PathStrings` | `path_strings` |
| `storage/SourceUris` | `source_uris` |
| `storage/PhotoUploadTarget` | `photo_upload_target::PhotoUploadTarget` |
| `config/S3Properties` (+ `Connection`) | `config::{S3Properties, S3Connection}` |
| `config/SharedStorageProperties` | `config::SharedStorageProperties` |
| `config/OwnDirectoriesProperties` (+ `DirectoryEntry`) | `config::{OwnDirectoriesProperties, DirectoryEntry}` |
| `utils/LibraryPathValidator` | `library_path` |
| `utils/SafeFilename` | `safe_filename` |
| `disk/src/test/.../storage/FakeObjectStore` | `fake::FakeObjectStore` (feature `test-util`) |
| `core/src/testFixtures/.../GarageContainer` | `dev/garage.sh` |

Queries that the Java code runs through repositories (`directories`, `node`): `findByName`,
`findByDirectoryTypeAndNodeEntity`, `findAttachedNodes`, `findLibraryDirectoriesByLibraryType`,
directory and node by id, node by name, and the insert of the node's own row. Each is run by a
test against the migrated schema.

Tests: every test of `PathStringsTest`, `LocalCacheStoreTest`, `ObjectStoreRegistryTest`,
`LocalCopyTest`, `LocalLibraryWriteStoreTest`, `S3LibraryWriteStoreTest`, `S3TmpStoreTest`,
`LibraryPathValidatorTest` and `SafeFilenameTest`, with the same inputs and expected values, in
the module of the code they describe. `S3ObjectStoreIntegrationTest` is `tests/s3_garage.rs`;
it runs only with `ISTER_TEST_S3_ENDPOINT`, `ISTER_TEST_S3_ACCESS_KEY` and
`ISTER_TEST_S3_SECRET_KEY` set (`dev/garage.sh` starts a Garage and prints them). Where the
Java tests use Mockito, the tests here use `testing::ScriptedStore`, which records every call
and answers from a script. Classes that had no test of their own in Java (`FileAccess`,
`S3CacheStore`, `CacheDirectoryResolver`, `LibraryWriteStoreResolver`, `TmpStoreProvider`,
`PhotoUploadTarget`, the three configuration classes) got tests here.

## Not ported

- **`NodeService`** (`core/.../service`) is not part of this crate's assignment, but
  `CacheDirectoryResolver` and `LibraryWriteStoreResolver` need its
  `getOrCreateNodeEntityForThisNode`. `node::ThisNode` holds exactly that one method.
  `updateOrCreateNodeEntityForThisNode` (startup) is not here. When node identity gets its
  home in `ister-core`, `ThisNode` should move there or be replaced by it.
- **`PhotoProperties`** as a whole: only `app.ister.photos.upload-directory` is read, by
  `PhotoUploadTarget::from_config`.
- **The `FileFromPathEntity` overloads** (`ObjectStoreRegistry.forEntity`, `LocalCopy.of(entity)`,
  `LocalCopy.localPathOrNull(entity)`): a row here carries `directory_entity_id`, not the
  directory. The caller loads the directory (`directories::find_by_id`) and calls the
  `(directory, path)` form. The tests of the overloads are ported against that form;
  `LocalCopyTest.ofEntityUsesTheEntityDirectoryAndPath` has nothing left to test.
  `ObjectStoreRegistry.keyOf(entity)` is `ObjectStoreRegistry::key_of(path)`.
- **`ObjectStoreRegistry.close()` / `S3ObjectStore.close()`**: the clients are released when
  the registry is dropped.
- **The `@Scheduled` annotation on `LocalCopy.sweep`**: there is no scheduler here.
  `LocalCopy::run_sweeps` is the loop (a sweep at start, then one after every
  `app.ister.s3.local-copy-sweep-interval`); whoever assembles the server spawns it.
- **Null arguments** (`PathStrings.fileName(null)`, `ObjectRef.isS3Uri(null)`,
  `ObjectStoreRegistry.forUri(null)`, `SafeFilename.require(null)`,
  `LibraryPathValidator.requireRelative(null)`): the functions take `&str`; the assertions of
  the Java tests on `null` have no counterpart.

## Knowing deviations

- **Everything that touches a bucket, the database or a file is `async`**, and `InputStream`
  became `Body` (`Pin<Box<dyn AsyncRead + Send>>`). `ObjectStore::list` and `CacheStore::list`
  return a `BoxStream` of `Result`s, lazily paginated like the Java streams; a failure half
  way is an `Err` item instead of an unchecked exception.
- **Methods that could not fail in Java return `Result` here** where the S3 variant can fail:
  `ObjectStore::stat` (Java throws the unchecked `S3Exception`), `CacheStore::exists`/`stat`,
  `LibraryWriteStore::exists`, `FileAccess::exists`, the `TmpStore` reads, `presign_get`.
- **One error type**, `StorageError`. `NoSuchFileException` for an object is `NotFound(uri)`,
  for a local file an `Io` of kind `NotFound`; `is_not_found()` answers for both (that is what
  `TmpStore::copy_to_local` and `LocalCopy::local_path` look at). `FileAlreadyExistsException`
  → `AlreadyExists(path)`, `AccessDeniedException` → `AccessDenied { path, reason }`,
  `IllegalArgumentException` → `InvalidArgument`, `IllegalStateException` → `State`, a bare
  `IOException(message)` → `Failed(message)`, a wrapped `SdkException` → `S3 { message, source }`.
  The messages are the Java ones.
- **`ObjectStat.last_modified`, `etag`, `content_type` are `Option`**, sizes are `u64`.
  `RangedObject.start`/`end`/`total_size` stay signed: an empty object served whole ends at -1,
  as in Java. `open_range` takes `Option<u64>` for the end where Java takes a negative number.
- **`ObjectStore::put(key, Path, …)` is `put_file`**, `CacheStore::write(key, Path, …)` is
  `write_file`, `write(key, byte[], …)` is `write_bytes`: no overloading.
- **`ObjectStoreRegistry` holds `Arc<dyn ObjectStore>`**, not `S3ObjectStore`, and has
  `ObjectStoreRegistry::of(stores)` next to `new(&S3Properties)`. That replaces the mocked
  registry of the Java tests and lets other crates test against `FakeObjectStore`.
- **`ThisNode::get_or_create` inserts with `on conflict (name) do nothing`** and reads the row
  back; the Java find-then-save fails on the unique constraint when two callers race.
- **`LocalCopy` takes and drops a pin under one lock.** In Java the count is changed outside
  `computeIfAbsent`/`remove`, so a reader can be left holding a pin that is no longer in the
  map. Same behaviour otherwise, including what the sweep does not subtract when a folder
  cannot be removed.
- **`LocalLibraryWriteStore::write_chunk` flushes the file also when the body failed**, so a
  write still in flight cannot land after a retry truncated the file. The Java channel writes
  synchronously and has no such window.
- **Local stored paths are normalized by `path_strings::normalized`** (single separators, no
  trailing one) where Java gets that from `Path.toString()`: `LocalCacheStore` and
  `LocalLibraryWriteStore::complete` return and report the same strings as Java. `.`/`..`
  segments are left alone, as `Path.of` leaves them.
- **`S3ObjectStore`**:
  - Built on `aws-sdk-s3` with `force_path_style` from `path-style`, connect timeout 10 s,
    read timeout 5 min, and for a connection with an endpoint
    `RequestChecksumCalculation::WhenRequired` + `ResponseChecksumValidation::WhenRequired`,
    as in Java. The retry policy is the SDK's default (3 attempts) instead of the Java SDK's.
  - Without an access key the default credentials chain is used, built at the first request
    instead of in the constructor, so that building a client stays synchronous and does no I/O.
  - A streamed `put`/`upload_part` sends exactly `length` bytes with that `Content-Length`; a
    body that ends early fails the request (`UnexpectedEof` underneath) and stores nothing.
    As in Java, a streamed body is not retried by the client.
  - A blank `region` is refused when the store is built (`State`); in Java `Region.of("")`
    throws at the same moment.
  - `copy_to_local` removes its `.part` file after any failure; Java leaves it after a failed
    `Files.move`.
  - `presign_get` is done by the same client (`presigned`), there is no separate presigner.
- **`S3TmpStore::media_file_ids` only accepts the 36-character hyphenated form** of a UUID,
  which is what the ids are written as. `UUID.fromString` also accepts shortened groups
  (`1-2-3-4-5`), `Uuid::parse_str` also accepts the form without hyphens; neither occurs.
- **`S3Properties.local_copy_max_bytes`**: a negative value is read as 0. In Java it stays
  negative; both sweep everything that is not pinned.
- **`OwnDirectoriesProperties::names()` leaves out an entry without a name**; Java returns
  `null` for it. (`ister-core`'s queue names read the same key and refuse such an entry.)
- **`PhotoUploadTarget::node_url` takes the `LibraryWriteStoreResolver` as an argument**
  instead of holding one.
- **`FakeObjectStore`** answers `RangeNotSatisfiable` for a range that starts past the end
  (the Java fake throws from `Arrays.copyOfRange`), remembers content types, and can tell which
  multipart uploads are pending. Its ETags are made up differently; nothing depends on them.

## Java behaviour that looks like a bug, ported as it is

- `LocalCacheStore.write(key, body, length, …)` ignores `length`: it copies the stream to its
  end.
- `LocalCopy.sweep`: when a copy was deleted but its folder could not be (another file in it),
  the size is not subtracted from the running total, so one more copy than needed may go.
- `LocalLibraryWriteStore.complete` without `overwrite`: between the `exists` check and the
  rename another writer can create the target, which the rename then replaces. The Java
  comment says as much.
- `CacheDirectoryResolver.forThisNodeIfAny` takes "the first" cache directory of the node
  without an order. With more than one, which one is not defined, there or here.

## Not verified

- `S3ObjectStore` against AWS itself (no endpoint, virtual-hosted addressing, the default
  credentials chain). Verified against Garage v2.6.0 only: `tests/s3_garage.rs`, 7 tests.
- That a file written by the Java server is read by this crate and the other way round was not
  exercised with both servers running; it rests on the paths, keys and staging names being the
  same, which the ported tests assert.
- `LocalLibraryWriteStore`'s fallback for a target on another filesystem than the staging
  folder (copy + remove) has no test: it needs two filesystems.
