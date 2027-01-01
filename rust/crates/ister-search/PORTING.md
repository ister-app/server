# ister-search: state of the port

Source: `search/src/main/java/app/ister/search/` (all of it) and `search/src/main/resources/search.yaml`.

`cargo test -p ister-search`: 71 tests. None reaches the internet (Typesense is a wiremock server on
localhost); 11 of them need the test database (`eval "$(rust/dev/test-services.sh)"`) and return
early without it. No test talks to a real Typesense.

## Ported

| Java class | Rust |
| --- | --- |
| `config/TypesenseProperties` | `src/config.rs` (`TypesenseProperties::from_config`, `base_url`), keys `app.ister.typesense.{enabled,host,port,protocol,api-key,collection}` |
| `core LanguageProperties` (`tags`, `primaryTag`, `iso3`) | `src/config.rs` (`Languages`), key `app.ister.languages`; the ISO 639 table is `ister_worker::language::iso3` |
| `SearchDocument` (+ `Builder`) | `src/document.rs` (`SearchDocument`): fields in the order they were set, written as a JSON object, nothing null |
| `SearchDocumentMapper` | `src/document.rs`: one `*Source` struct per searchable type with `document(&Languages)` |
| `TypesenseClient` | `src/client.rs` (`TypesenseClient`, `TypesenseError`): the same nine requests, same paths, query strings, bodies and headers |
| `SearchIndexService` | `src/index.rs` (`SearchIndexService`: `upsert`, `delete`, `reindex`, `ensure_collection`) |
| the repositories it reads through (`findById`, `findAll(Pageable)` of nine repositories) | `src/source.rs`: one statement per type (`find`, `page`, `find_document`) |
| `TypesenseInitializer` | `SearchIndexService::initialize` (the caller runs it once at startup) |
| `SearchQueryService` (+ `SearchHit`) | `src/query.rs` |
| `events/HandleSearchIndexRequested`, `HandleSearchReindexRequested` | `src/handlers.rs` (`SearchIndexRequestedHandler`, `SearchReindexRequestedHandler`) |
| `config/SearchQueueConfig` | `handlers::listeners`: both handlers on `app.ister.server.SearchIndexRequested` / `…SearchReindexRequested`; adding a listener to `Consumers` is what declares its queue |

### Tests

Every Java test has a counterpart with the same inputs and expected values:

| Java test class | Rust |
| --- | --- |
| `SearchDocumentMapperTest` (12) | `src/document.rs` tests |
| `TypesenseClientTest` (14) | `tests/client.rs` (wiremock instead of `MockRestServiceServer`) |
| `SearchQueryServiceTest` (2) | `tests/client.rs` (`search_maps_hits_to_typed_ids_in_order`, `search_is_empty_when_there_are_no_hits`), through the real client against wiremock instead of a mocked client |
| `SearchIndexServiceTest` (6) | `tests/index.rs`, with rows in the test database and wiremock instead of mocked repositories and a mocked client |
| `HandleSearchIndexRequestedTest` (7) | `tests/handlers.rs`; `rejectsWrongEventType` has no counterpart here: refusing a message of another event type is done by `ister-core`'s consumer for every handler, and tested there |

Added on top: the exact schema text, the exact search URL (encoding included), the allowed-libraries
filter, the 404-on-upsert recovery, paging over more than one page, every SQL statement against the
real schema, the configuration keys and environment variables.

## Not ported

- Nothing of the module is left out. What is outside the module and therefore not here: the GraphQL
  `search` query that hydrates the hits from PostgreSQL and checks library access, the
  `rebuildSearchIndex` mutation, and the places that publish `SEARCH_INDEX_REQUESTED`
  (`ServerEventService.createSearch*Event`).
- No binary wires this crate up yet: something has to build a `SearchIndexService`, call
  `initialize()` at startup and add `listeners(..)` to the node's `Consumers`.

## Deviations from the Java behaviour

1. **No transaction around the Typesense call.** Java's `upsert` is `@Transactional(readOnly = true)`
   and so holds a connection while it talks to Typesense. Here a row and its metadata are read with
   one statement (the metadata as a JSON aggregate), which gives the same consistent view without a
   transaction, and the connection is back in the pool before the HTTP request.
2. **A rebuild pages by id (keyset), not by offset.** Java pages with `findAll(PageRequest.of(n, 200))`
   without a sort, so a row inserted or deleted during a rebuild can be skipped or sent twice. Here
   each page is `id > last id order by id limit 200`. The loop ends on a page of fewer than 200 rows
   instead of on a count query, so a table of exactly 200·n rows costs one extra, empty read.
3. **The order of metadata rows is fixed.** Java's `metadataEntities` has no `@OrderBy`; "the first
   row" (two rows in one language; the fallback of an episode/track title when there is no row in
   the primary language) is whatever order PostgreSQL returns. Here it is `date_created, id`.
4. **A configured language tag without an ISO 639-3 code** (`xx`) is skipped when the localized
   fields are filled, and as primary language falls through to the first metadata row. Java throws
   `MissingResourceException` out of `Locale.getISO3Language()`, which fails every index event.
   The schema and `query_by` still name the tag's fields in both.
5. **An index request without `action`, without `entityId`, or an upsert without `entityType`** is
   `HandlerError::Permanent` (dead-lettered at once). Java throws a `NullPointerException`, which is
   retried twice first and then dead-lettered.
6. **Requests have timeouts** (5 s to connect, 60 s for a whole request). The Java `RestClient` has
   none configured. A timeout is a `TypesenseError::Transport` and is retried like any other failure.
7. **A search term with `{` or `}`.** Java puts the term into a URI template, so `{x}` in a term is
   taken for a template variable and the search fails with `IllegalArgumentException`. Here the
   braces are percent-encoded and searched for. Everything else in the query string is encoded as
   Spring's template encoding does it (`,` `:` `+` `*` kept; `=` `&` space `[` `]` encoded).
8. **A search hit that is no document of ours** (unknown `type`, `id` that is no UUID) is a
   `TypesenseError::Hit`, where Java throws `IllegalArgumentException`. Both fail the search.
   `java.util.UUID.fromString` accepts some forms `Uuid::parse_str` does not (groups with fewer
   digits) and the other way round (no hyphens, braces); ids in the index are always written by
   `Uuid`/`UUID.toString`, so it does not come up.
9. **The JSON-lines import is sent as UTF-8** with `Content-Type: text/plain`. That is what the Java
   server is believed to send (Boot gives its `RestClient.Builder` a UTF-8 string converter); with a
   bare `StringHttpMessageConverter` it would be ISO-8859-1. Not verified against a running Java node.
10. **Blank** (`localized` values, titles) follows `String.isBlank`: the no-break spaces are text and
    U+001C–U+001F are whitespace, unlike `char::is_whitespace`.
11. `enabled` and the other properties are read once, when the service is built, as Spring binds
    them once; the handlers consult the value on every message.

## Ambiguities

- `alias_target` for an answer without `collection_name` gives `Some("")`, as
  `path("collection_name").asString()` is assumed to do in Jackson 3 for a missing node. Either way
  the alias then counts as existing.
- The `X-TYPESENSE-API-KEY` header is sent even when the key is empty, as Spring's
  `defaultHeader(name, "")` does.
