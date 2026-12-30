---
description: "Why Ister ships as a GraalVM native image and what that demands: reflection hints, runtime toggles, Flyway discipline, Testcontainers tests and CI."
---

# Native image and testing

## GraalVM native image is the production artifact

The Docker image ships a GraalVM native image (`./gradlew nativeCompile`, `Dockerfile.native`), and
that constrains how code is written:

- **Never use `@ConditionalOnProperty` for a runtime-toggleable feature.** Bean conditions are
  evaluated and frozen at native-image *build* time; a conditional bean is baked out of the
  production image and no property can bring it back. Check the flag **inside** the bean instead —
  the Typesense handlers are the reference example ([chapter 6](06-search.md)). The prohibition is
  about *runtime* toggles; a condition whose value is fixed at build time is technically fine but
  easy to mistake for a runtime switch. The rule holds without exceptions: the two schedulers that
  once used `@ConditionalOnProperty` (`worker/.../PreTranscodeScheduler` and
  `ContinueWatchingRebuildScheduler`) have been converted to runtime-checked `@Value` flags with an
  early return, like the cleanup schedulers — their `.enabled` properties now work at run time.
- **Reflection and resource hints are hand-maintained** per module under
  `src/main/resources/META-INF/native-image/`. Nothing generates them; forgetting one surfaces only
  in the native image, not in JVM runs.
- A properties file imported via `spring.config.import` needs an entry in its module's
  `resource-config.json` (see `search/src/main/resources/META-INF/native-image/`).
- **AWT works in the native image, but only with hand-fed JNI hints.** PDFBox touches AWT even for
  a plain page count (`PDDocument`'s static init warms up the color subsystem), and the JDK's AWT
  native libraries look up classes, fields and methods through JNI at run time — every one of them
  must be listed in `disk/.../native-image/jni-config.json` or the lookup fails and the class
  initializer dies for the lifetime of the process. The charset flag `-H:+AddAllCharsets`
  (server `build.gradle`) is part of the same story: PDFBox's `BaseParser` wants Windows-1252,
  which the image drops by default. The generated `libawt*.so` files land next to the binary in
  `build/native/nativeCompile` and ship with it (`Dockerfile.native` copies the whole directory).

## Database schema discipline

Prod runs `hibernate.ddl-auto=validate`: an entity change without a matching Flyway migration fails
startup. Migrations live in `database/src/main/resources/db/migration/V<n>__<name>.sql` (latest:
see `ls database/src/main/resources/db/migration | sort -V | tail -1`), are **forward-only**, and
are also shipped as a separate image (`Dockerfile.migrations`).
Never edit a migration that has been applied anywhere.

## Testing

- Unit tests are JUnit 5 + Mockito; Mockito runs as a `-javaagent`, wired in the root
  `build.gradle`.
- `jimfs` (in-memory filesystem) backs the disk/file-path tests; `FakeObjectStore` (disk tests) is the
  in-memory stand-in for an S3 bucket, and `CacheStoreMocks` stubs the cache-store seam in handler tests.
- `S3ObjectStoreIntegrationTest` (core) and `S3LibraryScanIntegrationTest` (server) run against a
  real [Garage](https://garagehq.deuxfleurs.fr/) through Testcontainers (`GarageContainer`, a core
  test fixture that assigns the single-node layout and imports a fixed access key; MinIO no longer
  publishes public images). Garage rejects the SDK's default aws-chunked checksum uploads over plain
  HTTP, which is why every S3 client — production and test — uses checksums `WHEN_REQUIRED`. The AWS SDK v2 (`software.amazon.awssdk:s3` + `url-connection-client`)
  ships its own native-image reachability metadata; no hand-maintained hints were needed for it.
- **ffmpeg must be on `PATH`** — the transcoder tests shell out to it, and CI installs it before the
  build.
- Integration tests are **not** a separate source set or task. They run under the normal `test`
  task, are named `*IntegrationTest`, and use Testcontainers PostgreSQL (and RabbitMQ for the
  dead-letter flow). They are annotated `@Testcontainers(disabledWithoutDocker = true)`, so **they
  silently skip when no container runtime is reachable** — a green `./gradlew test` does not prove
  they ran. Locally:

  ```bash
  systemctl --user start podman.socket
  DOCKER_HOST=unix:///run/user/$UID/podman/podman.sock ./gradlew test
  ```

Useful commands:

```bash
./gradlew build                                      # build all modules
./gradlew :core:test                                 # one module
./gradlew :worker:test --tests "app.ister.worker.…"  # one class
```

### The contract suite

`contract/` tests the server from the outside: two nodes in containers with their own media and a
stand-in for every outside service, over HTTP and the GraphQL websocket only. It covers who may call
what, what a scan makes of a tree of files, the streams packet by packet, every kind of media,
uploads, two nodes working as one, and crashes and services that fail. Nothing in it depends on Java,
so it also tells whether another implementation of the server would do; `CONTRACT_IMAGE` is the image
under test.

An operation or path that is added to the API needs its level in `contract/access.json` (checked in
the `contract-check` job, and with `contract/run.py check`) and a test that calls it with success, or
a reason in `contract/uncovered.json`. `contract/README.md` tells how to run it.

## CI and quality gate

CI runs `./gradlew build check jacocoTestReport sonar`. There is no separate linter or formatter —
quality gating is SonarCloud (`org.sonarqube`) plus Jacoco coverage, both part of `check`.

Coverage is measured over the whole build: the root `jacocoTestReport` merges the execution data of
every module's tests into one report (`build/reports/jacoco/test/jacocoTestReport.xml`), and that is
the report SonarCloud reads. So what the integration tests in `server` exercise in `disk`, `api` or
`database` counts; the per-module reports only show a module's own tests.

## Commits and releases

Commit subjects must be [Conventional Commits](https://www.conventionalcommits.org/) (`feat(scope):
…`, `fix: …`, `!`/`BREAKING CHANGE:` for breaking); a `commit-lint` job fails the PR otherwise, and
`.github/workflows/release.yml` derives both the version bump and the release notes from them — see
`CONTRIBUTING.md`.

Releases are cut nightly and automatically. **Never bump `version` in `build.gradle` by hand**:
`main` always carries a `-SNAPSHOT`, and only the tagged release commit carries a clean version.
`docker-publish.yml` tags every main push with the gradle project version next to `main`; the server
and migrations images get the same tag so downstream pins stay in lockstep.


