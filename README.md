# Ister server

Ister is a self-hosted media server (in the spirit of Plex/Jellyfin) built with Spring Boot and Java 25.
It scans media libraries (movies, TV shows, music, books, comics and podcasts), fetches metadata
from TMDB, MusicBrainz, Open Library, Wikidata/Wikipedia and podcast feeds, and streams
HLS-transcoded media to clients over REST and GraphQL. Multiple nodes can form a cluster: one
node can transcode media that lives on another node's disks.

Want to try it? The [quick start](doc/admin/en/01-quick-start.md) gets a runnable stack —
including a bundled development Keycloak — up in about ten minutes from the reference
`docker-compose.yml`.

Published documentation: administration at [ister.app/server](https://ister.app/server),
architecture at [ister.app/development](https://ister.app/development).

## Architecture at a glance

Gradle multi-module project; all significant work flows through RabbitMQ events
(see the [documentation](doc/README.md) — per-flow diagrams and developer chapters under
[doc/architecture/](doc/architecture/en/00-overview.md), an operator guide under
[doc/admin/](doc/admin/en/00-introduction.md)):

| Module | Responsibility |
| --- | --- |
| `server` | Spring Boot entry point |
| `core` | Shared infra: event contract (`Handle`), queue names, `MessageSender`, event DTOs |
| `database` | JPA entities, repositories, Flyway migrations |
| `api` | REST controllers + GraphQL schema/resolvers and websocket subscriptions |
| `disk` | Library scanning, file-type event handlers, epub/comic/image serving, crop & intro/outro detection, startup tasks |
| `worker` | Metadata fetching (TMDB, MusicBrainz, Open Library, Wikidata, podcast feeds), analysis jobs |
| `search` | Optional Typesense full-text search: index handlers + query service |
| `transcoder` | FFmpeg-based HLS transcoding (hardware acceleration optional) |

Failed event handlers are retried with backoff; when retries are exhausted the message is
republished to the `app.ister.server.dead-letter` queue with the exception preserved in headers.

## Run locally for development

Start PostgreSQL and RabbitMQ:

```shell
podman-compose -f docker-compose-local.yml up database rabbitMQ
```

Then run the application:

```shell
./gradlew bootRun
```

Local dev credentials live in `docker-compose-local.yml` (DB `ister`/`ister`,
RabbitMQ `user`/`password`). Machine-specific overrides go in `*-local.yaml`
files (gitignored), e.g. `core/src/main/resources/core-local.yaml`, picked up as the `local`
profile variant of the module's YAML file. To run the whole
stack from images instead — including an OIDC provider (a development Keycloak with a
pre-imported realm, `keycloak/Ister-realm.json`) — use the reference `docker-compose.yml`;
the [quick start](doc/admin/en/01-quick-start.md) walks through it.

## Configuration

Everything is env-overridable; the most important settings:

| Setting | Env var / property | Notes |
| --- | --- | --- |
| PostgreSQL | `DB_HOST`, `DB_PATH`, `DB_NAME`, `DB_USER`, `DB_PASSWORD` | defaults target localhost |
| RabbitMQ | `SPRING_RABBITMQ_HOST`, `SPRING_RABBITMQ_PORT`, `SPRING_RABBITMQ_USERNAME`, `SPRING_RABBITMQ_PASSWORD` | |
| OIDC issuer | `OIDC_URL` | Keycloak-compatible; JWT resource server |
| TMDB | `app.ister.server.TMDB.apikey` | API read access token; metadata is skipped without it |
| Languages | `ISTER_LANGUAGES` (`app.ister.languages`) | app-wide list of ISO-639-1 tags (default `en,nl`); drives both which languages TMDB metadata is fetched in and which languages search indexes — see [Languages](#languages) |
| Typesense | `TYPESENSE_ENABLED`, `TYPESENSE_HOST`, `TYPESENSE_PORT`, `TYPESENSE_API_KEY` | optional full-text search (GraphQL `search` query); run the `rebuildSearchIndex` mutation once after enabling to build the initial index |
| FFmpeg | `FFMPEG_DIR`, `MKVEXTRACT` | binary locations |
| Cache/tmp | `CACHE_DIR`, `TMP_DIR` | HLS segments and image cache |
| Object storage (S3) | `app.ister.s3.connections[n].*`, `app.ister.disk.directories[n].s3-connection` / `.prefix`, `CACHE_S3_CONNECTION`, `TMP_S3_CONNECTION` | libraries in an S3-compatible bucket (AWS, MinIO, Garage, Ceph), attached to several nodes at once; optionally the cluster-shared cache and HLS transcode store — see the [object storage chapter](doc/admin/en/10-object-storage.md) |
| Photos | `PHOTOS_TRASH_RETENTION`, `PHOTOS_UPLOAD_DIRECTORY`, `PHOTOS_UPLOAD_MAX_BYTES`, `PHOTOS_SCAN_INTERVAL`, `PHOTOS_GEOCODER_URL`, `PHOTOS_MAP_TILE_URL` | `PHOTO` libraries: personal photos per user, phone backup with hash verification, shared albums, a trash; place names and a map are optional and can come from a HomeMaps server — see the [photos chapter](doc/admin/en/12-photos.md) |
| Media upload | `UPLOAD_ENABLED`, `UPLOAD_CHUNK_SIZE`, `UPLOAD_MAX_ACTIVE_SESSIONS`, `UPLOAD_SESSION_IDLE_TIMEOUT`, `UPLOAD_MIN_FREE_SPACE` | admins upload media from the player into a chosen library directory (local disk or S3): scanner-backed preview, resumable chunks — see the [uploading media chapter](doc/admin/en/11-uploading-media.md) |
| Node identity | `app.ister.server.name`, `app.ister.server.url`, `app.ister.cluster.name` | unique per node |
| Libraries | `app.ister.disk.libraries[n].*`, `app.ister.disk.directories[n].*` | see `disk/src/main/resources/disk.yaml` |
| Transcoder | `app.ister.transcoder.hls.*` | hwaccel (`vaapi`/`nvdec`), concurrency, timeouts |
| Analysis backfills | `app.ister.server.crop-detect-backfill`, `app.ister.server.segment-detect-backfill` | both default `true`: the first scan after an upgrade re-analyzes every pre-existing file (crop) and fingerprints every episode (intro/outro) — set `false` to defer on very large libraries |
| Segment detection | `app.ister.server.segment-detect.chunk-size` (4), `app.ister.server.blur-hash.chunk-size` (500) | chunked processing, sized against the RabbitMQ consumer timeout |
| Continue watching | `CONTINUE_WATCHING_HISTORY_DAYS`, `CONTINUE_WATCHING_REBUILD_CRON` | how far back the continue-watching list looks (default 150 days), and when the nightly rebuild of that list runs. It also drives what pre-transcoding keeps warm. |
| External metadata endpoints | `spring.cloud.openfeign.client.config.tmdb.url`, `app.ister.worker.tmdb.image-base`, `app.ister.worker.musicbrainz.base` / `.coverart-release-base` / `.coverart-release-group-base` / `.commons-filepath-base`, `app.ister.worker.openlibrary.base` / `.covers-base` / `.author-photo-base`, `app.ister.worker.wikidata.entity-base` / `.api-base`, `app.ister.worker.wikipedia.summary-template`, `app.ister.api.podcast.itunes-base` | every external source the workers call; defaults are the real services. The chart's CI points them all at one WireMock pod (`chart/ci/mock-external.yaml`) so e2e runs offline and deterministically |

## Multi-node

Every node runs the same application with its own `app.ister.server.name` and the directories it
owns. Heavy queues are directory-scoped (`app.ister.server.TranscodeRequested.<directory>`), so
work is picked up by the node that holds the source file; produced segments are pushed to the
requesting node via `POST /transcode/upload/{id}/{fileName}`, authenticated with short-lived node
tokens. A powerful **helper node** can additionally serve other nodes' directories for
transcoding, intro/outro detection and subtitle extraction (`app.ister.helper.disks[n].name`,
`.jobs`), reading the source over HTTP; an owner can hand a job family off entirely with
`app.ister.helper.offload-jobs`. See the [multi-node chapter](doc/admin/en/05-multi-node.md).
An S3 directory has no owner: every node that configures it is attached and shares its queues
(scan, analysis, transcode, streaming); with the shared S3 cache/tmp stores enabled, derived files
and HLS output are published to the bucket instead of pushed node-to-node.

## Languages

A single app-wide list of supported languages drives everything multilingual. It is configured as
comma-separated **ISO-639-1 / BCP-47 tags** and defaults to `en,nl`:

```yaml
# core.yaml
app:
  ister:
    languages: "${ISTER_LANGUAGES:en,nl}"
```

The list is exposed as `LanguageProperties` (`core/.../config/LanguageProperties.java`) and consumed
by two subsystems:

- **Metadata fetching (worker).** For every configured tag, TMDB details are fetched in that
  language, producing one `MetadataEntity` row per language per media item (title, description,
  genre, release date). The first tag is the primary/fallback language. When TMDB has no
  translation in a language it echoes the original title (Japanese for anime) with an empty
  overview; the worker detects that and stores the English title and texts in that language's row
  instead, so a Dutch listing never shows a Japanese title.
- **Search (Typesense).** The collection schema and the search query are generated from the same
  list: each language gets its own `title_<tag>` / `description_<tag>` / `genre_<tag>` fields, each
  carrying the matching Typesense `locale` so tokenization is language-aware. A search queries across
  all language fields at once.

Two code systems are in play and bridged automatically: TMDB and the Typesense `locale`/field suffix
use the ISO-639-1 tag (`en`), while `MetadataEntity.language` is stored as ISO-639-3 (`eng`, via
`Locale.forLanguageTag(tag).getISO3Language()`).

### Adding or changing a language

1. Update the list, e.g. `ISTER_LANGUAGES=en,nl,de`, and restart.
2. **Re-scan / re-fetch metadata** so the new language's `MetadataEntity` rows are created from TMDB
   (the index can only surface metadata that exists in PostgreSQL).
3. Run the `rebuildSearchIndex` GraphQL mutation once. The Typesense collection schema is fixed at
   creation time, so a new language needs a fresh collection; `rebuildSearchIndex` builds one and
   swaps the alias, keeping search live during the rebuild.

Removing a language and reindexing simply drops its fields from the new collection; the stored
`MetadataEntity` rows are left untouched.

## API

- REST + GraphQL (schema: `api/src/main/resources/graphql/schema.graphqls`; GraphiQL enabled in dev).
- Auth: OAuth2 JWT (OIDC). HLS/image requests can also authenticate with a short-lived
  `?token=` stream token, which the server injects into playlist URIs.
- Actuator (health/metrics/prometheus) listens on management port `8081`.

## Testing

```shell
./gradlew test
```

Integration tests (Flyway + native queries against real PostgreSQL, full-application boot with
RabbitMQ, dead-letter flow) use Testcontainers and are skipped when no container runtime is
reachable. To run them locally with rootless podman:

```shell
systemctl --user start podman.socket
DOCKER_HOST=unix:///run/user/$UID/podman/podman.sock ./gradlew test
```

Beyond the module tests, the [chart repo](https://github.com/ister-app/chart) runs a full
end-to-end suite against a kind deployment of this server: scanning every library type,
metadata enrichment against mocked external sources, HLS streaming with a real transcode,
epub serving, search and watch status — plus the player repo's Flutter integration tests on
top of the same deployment. See the chart README under "CI".

## Create a test video

```shell
ffmpeg -f lavfi -i color=size=1280x720:rate=25:color=yellow -f lavfi -i anullsrc=channel_layout=stereo:sample_rate=44100 -f lavfi -i anullsrc=channel_layout=stereo:sample_rate=44100 -map 0 -map 1 -map 2 -metadata:s:v:0 language=deu -metadata:s:a:0 language=nld -t 3 output.mkv
```
