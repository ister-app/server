# The server in Rust

The Rust implementation that is to replace the Java server, one piece at a time, in a running
cluster. A Rust node and a Java node share the PostgreSQL schema, the RabbitMQ queues and message
format, the configuration keys and the HTTP interface between nodes; `contract/` (the black-box
suite one directory up) is the judge of both.

```bash
eval "$(rust/dev/test-services.sh)"   # PostgreSQL with the migrated schema + RabbitMQ, in containers
cd rust && cargo test                 # without the line above the integration tests are skipped
```

The server alone on one computer (`doc/admin/en/14-standalone.md`) is started for real by a
script, which `.github/workflows/standalone.yml` runs on Linux, Windows and macOS:

```bash
cd rust && cargo build -p ister-server
dev/standalone-smoke.py target/debug/ister-server "$(dev/fetch-postgres.py target/postgres)"
```

## Crates

| Crate | What | Java counterpart |
|---|---|---|
| `ister-wire` | the messages between nodes and their queue names | `core/.../eventdata`, `MessageQueue` |
| `ister-config` | the configuration: same YAML files, keys, environment variables | Spring's property handling |
| `ister-core` | handler contract, retry and dead-lettering, RabbitMQ runtime, scheduler, live status, FFmpeg | `core` |
| `ister-db` | one struct per table, a database per test | `database/.../entity` |
| `ister-storage` | directories on disk and in S3, cache and tmp stores | `core/.../storage` |
| `ister-standalone` | a server alone on one computer: its own PostgreSQL, the migrations, settings chosen in an app | — |
| `ister-idp` | the server's own sign-in: an OIDC issuer with accounts in the database | — |
| `ister-agent` | computers that joined the cluster to transcode: FFmpeg runs handed to a desktop, and the desktop's side of it | — |
| `ister-node` | tokens between nodes, the other node as a source of files | `core/.../node` |
| `ister-domain` | what several parts share: scanner helpers, events, library access, continue watching, maintenance | `database` services, `core` services |
| `ister-query` | the larger read queries: filters, photo lists and photo access | `api` query services |
| `ister-playback` | play queues, sessions, playlists, remote control | `api` playback services |
| `ister-search` | Typesense: index handlers and the query service | `search` |
| `ister-worker` | metadata providers and their handlers | `worker` |
| `ister-disk` | scanning, path parsing, file handlers, clean-up jobs | `disk` (events, scanners, schedulers) |
| `ister-transcoder` | HLS playlists, FFmpeg passes, subtitles, the `/hls` routes | `transcoder` |
| `ister-files` | downloads, images, readers, games, photos and uploads over HTTP | `disk` (controllers and their services) |
| `ister-web` | HTTP server, authentication, the GraphQL transport | Spring Security and MVC configuration |
| `ister-api` | the GraphQL schema's resolvers and the small REST paths | `api` |
| `ister-server` | the binary: reads the configuration and starts every part | `server` |

`Dockerfile.rust` (one directory up) builds the image; it does not migrate the database, so it
runs behind `Dockerfile.migrations` as the native image does. To hold it against the contract:

```bash
podman build -f Dockerfile.rust -t localhost/ister-contract-server .
podman build -f Dockerfile.migrations -t localhost/ister-contract-migrations .
CONTRACT_IMAGE=localhost/ister-contract-server \
CONTRACT_MIGRATIONS_IMAGE=localhost/ister-contract-migrations contract/run.py
```

## Rules of the port

- **The Java code is the specification, its tests are the oracle.** Port the behaviour, not the
  class structure; port every test that describes behaviour, with the same inputs and expected
  values. A place where the Rust code knowingly does something else is written down in the
  crate's `PORTING.md`, with the reason. So is everything that is not ported yet.
- **Interfaces stay byte for byte**: table and column names, queue names and message JSON,
  configuration keys and environment variables, file names in the cache and tmp directories,
  playlist and segment names, HTTP paths between nodes. The Java server reads what a Rust node
  writes and the other way round.
- **The schema belongs to Flyway.** No migrations of our own here: a server that runs alone
  (`ister-standalone`) applies the very same files, into Flyway's history table. `ister-db::rows` is generated from the
  migrated schema (`rust/dev/gen-rows.sh`); queries live with the code that needs them, written
  with `sqlx::query`/`query_as` (not the compile-time macros: there is no database at build
  time), and every query is run by at least one test against the real schema (`TestDb`).
- **A handler returns `HandlerError`**: `Permanent` for what looks the same on the next attempt,
  `ProviderBusy` for a provider that says so, anything else is retried and then dead-lettered.
  A failure no retry or replay can cure is handled in the handler.
- **No database transaction around an FFmpeg/ffprobe run or an HTTP call**, and never a write
  in a read-only transaction.
- **Outside processes stay outside processes**: ffmpeg, ffprobe, mkvextract, exiftool,
  vipsthumbnail. A test that needs one skips itself when it is not installed, except where CI
  demands it.
- Errors: `thiserror` for a crate's own error type, `anyhow` at the edges. No `unwrap`/`expect`
  outside tests unless the invariant is stated in the message. Logging through `tracing`.
- Comments say why, not what, and never refer to the port or to how the code came to be.
- A crate's dependencies that only it needs go in its own `Cargo.toml`; `[workspace.dependencies]`
  is for what several crates share.
