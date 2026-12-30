---
description: "Waarom Ister als GraalVM native image wordt geleverd en wat dat vraagt: reflectie-hints, runtime-toggles, Flyway-discipline, Testcontainers-tests en CI."
---

# Native image en testen

## GraalVM native image is het productie-artefact

Het Docker-image bevat een GraalVM native image (`./gradlew nativeCompile`, `Dockerfile.native`),
en dat legt beperkingen op aan hoe je code schrijft:

- **Gebruik nooit `@ConditionalOnProperty` voor een feature die op runtime togglebaar moet zijn.**
  Bean-conditions worden geëvalueerd en bevroren op het *build*-moment van het native image; een
  conditionele bean wordt uit het productie-image gebakken en geen property krijgt hem terug. Check
  de vlag in plaats daarvan **binnen** de bean — de Typesense-handlers zijn het referentievoorbeeld
  ([hoofdstuk 6](06-search.md)). Het verbod gaat over *runtime*-toggles; een conditie waarvan de
  waarde op buildtijd vastligt kan technisch wel, maar is makkelijk aan te zien voor een
  runtime-schakelaar. De regel geldt zonder uitzonderingen: de twee schedulers die ooit
  `@ConditionalOnProperty` gebruikten (`worker/.../PreTranscodeScheduler` en
  `ContinueWatchingRebuildScheduler`) zijn omgezet naar runtime-gecheckte `@Value`-vlaggen met een
  early return, zoals de cleanup-schedulers — hun `.enabled`-properties werken nu wél op runtime.
- **Reflectie- en resource-hints worden met de hand bijgehouden**, per module onder
  `src/main/resources/META-INF/native-image/`. Niets genereert ze; er eentje vergeten merk je pas
  in het native image, niet in JVM-runs.
- Een properties-bestand dat via `spring.config.import` geïmporteerd wordt heeft een entry nodig in
  de `resource-config.json` van zijn module (zie `search/src/main/resources/META-INF/native-image/`).
- **AWT werkt in het native image, maar alleen met handmatig aangeleverde JNI-hints.** PDFBox
  raakt AWT zelfs voor een simpele paginatelling (de statische init van `PDDocument` warmt het
  kleursubsysteem op), en de AWT-native-libraries van de JDK zoeken klassen, velden en methodes op
  via JNI op runtime — elk daarvan moet in `disk/.../native-image/jni-config.json` staan, anders
  faalt de lookup en sneuvelt de class-initializer voor de rest van het procesleven. De
  charset-vlag `-H:+AddAllCharsets` (server `build.gradle`) hoort bij hetzelfde verhaal: PDFBox'
  `BaseParser` wil Windows-1252, dat het image standaard weglaat. De gegenereerde `libawt*.so`-
  bestanden komen naast de binary terecht in `build/native/nativeCompile` en reizen mee
  (`Dockerfile.native` kopieert de hele map).

## Databaseschema-discipline

Prod draait `hibernate.ddl-auto=validate`: een entity-wijziging zonder bijpassende
Flyway-migratie laat de startup falen. Migraties staan in
`database/src/main/resources/db/migration/V<n>__<name>.sql` (laatste: zie
`ls database/src/main/resources/db/migration | sort -V | tail -1`), zijn
**forward-only** en worden ook als apart image uitgeleverd (`Dockerfile.migrations`). Bewerk nooit
een migratie die ergens al toegepast is.

## Testen

- Unit-tests zijn JUnit 5 + Mockito; Mockito draait als `-javaagent`, aangesloten in de
  root-`build.gradle`.
- `jimfs` (in-memory filesystem) draagt de disk-/bestandspad-tests; `FakeObjectStore` (disk-tests) is
  de in-memory stand-in voor een S3-bucket, en `CacheStoreMocks` stubt de cache-store-naad in handler-tests.
- `S3ObjectStoreIntegrationTest` (core) en `S3LibraryScanIntegrationTest` (server) draaien tegen een
  echte [Garage](https://garagehq.deuxfleurs.fr/) via Testcontainers (`GarageContainer`, een
  test-fixture van core die de single-node-layout toewijst en een vaste access key importeert; MinIO
  publiceert geen publieke images meer). Garage weigert de standaard aws-chunked checksum-uploads van
  de SDK over plain HTTP, daarom gebruikt elke S3-client — productie en test — checksums
  `WHEN_REQUIRED`. De AWS SDK v2 (`software.amazon.awssdk:s3` + `url-connection-client`)
  levert zijn eigen native-image-reachability-metadata; er waren geen handmatige hints voor nodig.
- **ffmpeg moet op `PATH` staan** — de transcoder-tests shellen ernaar uit, en CI installeert het
  vóór de build.
- Integratietests zijn **geen** aparte source set of task. Ze draaien onder de normale `test`-task,
  heten `*IntegrationTest` en gebruiken Testcontainers PostgreSQL (en RabbitMQ voor de
  dead-letter-flow). Ze zijn geannoteerd met `@Testcontainers(disabledWithoutDocker = true)`, dus
  **ze worden stilletjes overgeslagen als er geen container-runtime bereikbaar is** — een groene
  `./gradlew test` bewijst niet dat ze gedraaid hebben. Lokaal:

  ```bash
  systemctl --user start podman.socket
  DOCKER_HOST=unix:///run/user/$UID/podman/podman.sock ./gradlew test
  ```

Handige commando's:

```bash
./gradlew build                                      # alle modules bouwen
./gradlew :core:test                                 # één module
./gradlew :worker:test --tests "app.ister.worker.…"  # één klasse
```

### De contractsuite

`contract/` test de server van buitenaf: twee nodes in containers met eigen media en een stand-in
voor elke externe dienst, uitsluitend via HTTP en de GraphQL-websocket. De suite controleert wie wat
mag aanroepen, wat een scan van een boom bestanden maakt, de streams pakket voor pakket, elk soort
media, uploads, twee nodes die als één werken, en crashes en diensten die falen. Niets erin hangt van
Java af, dus hij vertelt ook of een andere implementatie van de server voldoet; `CONTRACT_IMAGE` is
de image die getest wordt.

Een operatie of pad dat aan de API wordt toegevoegd, heeft een niveau nodig in `contract/access.json`
(gecontroleerd in de job `contract-check`, en met `contract/run.py check`) en een test die het met
succes aanroept, of een reden in `contract/uncovered.json`. In `contract/README.md` staat hoe je de
suite draait.

## CI en kwaliteitsbewaking

CI draait `./gradlew build check jacocoTestReport sonar`. Er is geen aparte linter of formatter —
de kwaliteitsbewaking is SonarCloud (`org.sonarqube`) plus Jacoco-coverage, allebei onderdeel van
`check`.

Coverage wordt over de hele build gemeten: de `jacocoTestReport` van het rootproject voegt de
uitvoeringsdata van de tests van elke module samen tot één rapport
(`build/reports/jacoco/test/jacocoTestReport.xml`), en dat rapport leest SonarCloud. Wat de
integratietests in `server` raken in `disk`, `api` of `database` telt dus mee; de rapporten per
module laten alleen de eigen tests van die module zien.

## Commits en releases

Commit-subjects moeten [Conventional Commits](https://www.conventionalcommits.org/) zijn
(`feat(scope): …`, `fix: …`, `!`/`BREAKING CHANGE:` voor breaking); een `commit-lint`-job laat de
PR anders falen, en `.github/workflows/release.yml` leidt er zowel de versiebump als de release
notes uit af — zie `CONTRIBUTING.md`.

Releases worden nachtelijks en automatisch gemaakt. **Bump nooit met de hand `version` in
`build.gradle`**: `main` draagt altijd een `-SNAPSHOT`, en alleen de getagde release-commit draagt
een schone versie. `docker-publish.yml` tagt elke push naar main met de gradle-projectversie naast
`main`; de server- en migrations-images krijgen dezelfde tag, zodat downstream-pins in de pas
blijven lopen.
