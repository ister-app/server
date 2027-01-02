# Changelog

## server v6.11.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `6.11.0` |
| `ghcr.io/ister-app/migrations` | `6.11.0` |

### Features

- feat(rust): the server in Rust ([`b7f3304d`](https://github.com/ister-app/server/commit/b7f3304d))
- feat(core): a node can leave events to another implementation ([`7f2101f4`](https://github.com/ister-app/server/commit/7f2101f4))

### Fixes

- fix(rust): the server listens on IPv6 as well as IPv4 ([`682116c6`](https://github.com/ister-app/server/commit/682116c6))

### Run

```sh
docker pull ghcr.io/ister-app/server:6.11.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v6.10.0...v6.11.0

## server v6.10.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `6.10.0` |
| `ghcr.io/ister-app/migrations` | `6.10.0` |

### Features

- feat(transcoder): AV1 and VP9 are passed on in fragmented MP4 ([`23bd28f8`](https://github.com/ister-app/server/commit/23bd28f8))

### Fixes

- fix(disk): the tags tell the disc and the guests of a track ([`4ad32a3c`](https://github.com/ister-app/server/commit/4ad32a3c))

### Run

```sh
docker pull ghcr.io/ister-app/server:6.10.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v6.9.1...v6.10.0

## server v6.9.1

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `6.9.1` |
| `ghcr.io/ister-app/migrations` | `6.9.1` |

### Fixes

- fix(disk): a scan asks again for an analysis that got lost ([`93ca5bdd`](https://github.com/ister-app/server/commit/93ca5bdd))
- fix(disk): the year of an album folder is read in front of a format ([`dce28a35`](https://github.com/ister-app/server/commit/dce28a35))
- fix(worker): the title and icon of a PS3 game are read by a node that has it ([`4914a563`](https://github.com/ister-app/server/commit/4914a563))
- fix(api): input that is no id or no month is the caller's mistake ([`fe554d8f`](https://github.com/ister-app/server/commit/fe554d8f))
- fix(docker): the JVM image reads file names with accents ([`c3f8f552`](https://github.com/ister-app/server/commit/c3f8f552))
- fix(transcoder): a node gets the playlists its neighbour already had ([`3f6414b7`](https://github.com/ister-app/server/commit/3f6414b7))
- fix(api): the name of a new device shows within seconds ([`f5ae9bd8`](https://github.com/ister-app/server/commit/f5ae9bd8))
- fix(database): saving the same sharing list twice no longer fails ([`1258dd59`](https://github.com/ister-app/server/commit/1258dd59))
- fix(core): REST paths ask for a role, and those between nodes for a node ([`8ade7219`](https://github.com/ister-app/server/commit/8ade7219))

### Other

- test(api): one call that may throw in the assertion ([`413461b4`](https://github.com/ister-app/server/commit/413461b4))
- refactor: resolve the open SonarCloud issues ([`fa1207f9`](https://github.com/ister-app/server/commit/fa1207f9))
- test: a contract suite that tests the server from the outside ([`e64d6af0`](https://github.com/ister-app/server/commit/e64d6af0))

### Run

```sh
docker pull ghcr.io/ister-app/server:6.9.1
```

**Full changelog**: https://github.com/ister-app/server/compare/v6.9.0...v6.9.1

## server v6.9.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `6.9.0` |
| `ghcr.io/ister-app/migrations` | `6.9.0` |

### Features

- feat(transcoder): 1080p, Dolby Digital and right HDR colours for video that has to be converted ([`2daba4e0`](https://github.com/ister-app/server/commit/2daba4e0))
- feat(transcoder): sound a television hands to its receiver ([`37822c37`](https://github.com/ister-app/server/commit/37822c37))
- feat(api): let the webOS app of Girens open the GraphQL websocket ([`878c0ff0`](https://github.com/ister-app/server/commit/878c0ff0))
- feat(disk): compute the blur-hash of a new image right away ([`6b1e5cd3`](https://github.com/ister-app/server/commit/6b1e5cd3))

### Fixes

- fix(transcoder): HDR is found where only the picture says it ([`8941edfb`](https://github.com/ister-app/server/commit/8941edfb))
- fix(worker): wait for a busy MusicBrainz instead of finding nothing ([`acd1dc96`](https://github.com/ister-app/server/commit/acd1dc96))
- fix(api): the webOS app of Girens opens the GraphQL websocket ([`cb813bbe`](https://github.com/ister-app/server/commit/cb813bbe))

### Run

```sh
docker pull ghcr.io/ister-app/server:6.9.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v6.8.1...v6.9.0

## server v6.8.1

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `6.8.1` |
| `ghcr.io/ister-app/migrations` | `6.8.1` |

### Other

- docs: Girens is the application for Ister, not the former player ([`9531a41a`](https://github.com/ister-app/server/commit/9531a41a))

### Run

```sh
docker pull ghcr.io/ister-app/server:6.8.1
```

**Full changelog**: https://github.com/ister-app/server/compare/v6.8.0...v6.8.1

## server v6.8.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `6.8.0` |
| `ghcr.io/ister-app/migrations` | `6.8.0` |

### Features

- feat(transcoder): burn a subtitle into the re-encoded video as a last resort ([`1cca5610`](https://github.com/ister-app/server/commit/1cca5610))
- feat(core): keep outages and final failures out of the dead-letter queue, record failed scheduled jobs ([`314adddd`](https://github.com/ister-app/server/commit/314adddd))

### Fixes

- fix(core): include the servlet context path in the default self-url ([`d51606bc`](https://github.com/ister-app/server/commit/d51606bc))
- fix(transcoder): wait for FFmpeg to be gone before a pass's work directory is removed ([`69440a48`](https://github.com/ister-app/server/commit/69440a48))
- fix(transcoder): store the keyframe grid in its own transaction, scan before the pass transaction ([`41b30fc0`](https://github.com/ister-app/server/commit/41b30fc0))
- fix(disk): claim the missing-files check outside its read-only transaction ([`e8f97467`](https://github.com/ister-app/server/commit/e8f97467))

### Other

- docs: burned-in subtitles, and why a client should not use them ([`22d96be7`](https://github.com/ister-app/server/commit/22d96be7))
- build: ship fontconfig and a font for burned-in text subtitles ([`0b4b128a`](https://github.com/ister-app/server/commit/0b4b128a))

### Run

```sh
docker pull ghcr.io/ister-app/server:6.8.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v6.7.0...v6.8.0

## server v6.7.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `6.7.0` |
| `ghcr.io/ister-app/migrations` | `6.7.0` |

### Features

- feat(transcoder): take the cut grid from a Matroska file's Cues, and keep copies out of the encode queue ([`717e5d1c`](https://github.com/ister-app/server/commit/717e5d1c))
- feat(transcoder): name what a variant really holds, and give the copied video in fragmented MP4 ([`0f6104f1`](https://github.com/ister-app/server/commit/0f6104f1))
- feat(disk): store what a video stream is made of, HDR and Dolby Vision included ([`c2c4f1ce`](https://github.com/ister-app/server/commit/c2c4f1ce))

### Fixes

- fix(transcoder): give the last interval of the cue check an end, and ask for packets only ([`7af908ef`](https://github.com/ister-app/server/commit/7af908ef))
- fix(transcoder): take a rendition for only opened when its first two segments were asked for ([`6a6500a0`](https://github.com/ister-app/server/commit/6a6500a0))
- fix(disk): keep artist and author artwork after a forced metadata refresh ([`b1d75078`](https://github.com/ister-app/server/commit/b1d75078))
- fix: list only artists with albums in a music library ([`370a7e85`](https://github.com/ister-app/server/commit/370a7e85))

### Dependency updates

- fix(deps): update aws sdk to 2.61.7 ([`74a9f498`](https://github.com/ister-app/server/commit/74a9f498))

### Other

- refactor: clear the last SonarCloud findings on the cue check and the queue depths ([`6d056323`](https://github.com/ister-app/server/commit/6d056323))
- ci: count what the transcoder tests on the image's FFmpeg cover ([`d664d415`](https://github.com/ister-app/server/commit/d664d415))
- test: cover the codec names, the cue reader and the photo place lookup ([`b523d536`](https://github.com/ister-app/server/commit/b523d536))
- refactor: clear the SonarCloud findings on the diagnostics and the transcoder ([`207555e5`](https://github.com/ister-app/server/commit/207555e5))

### Run

```sh
docker pull ghcr.io/ister-app/server:6.7.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v6.6.0...v6.7.0

## server v6.6.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `6.6.0` |
| `ghcr.io/ister-app/migrations` | `6.6.0` |

### Features

- feat(api): report incomplete library items and what the maintenance jobs found ([`1b2c51dd`](https://github.com/ister-app/server/commit/1b2c51dd))
- feat(core): report a node's build, ffmpeg and connection pool, and show its effective config ([`7387d7a9`](https://github.com/ister-app/server/commit/7387d7a9))
- feat(api): publish one event again for chosen items ([`b29f4649`](https://github.com/ister-app/server/commit/b29f4649))
- feat(transcoder): show pass progress, capacity, why a pass ended and a file's state ([`16559fd5`](https://github.com/ister-app/server/commit/16559fd5))
- feat(disk): diagnose why a path is or is not in the library ([`79b6ab57`](https://github.com/ister-app/server/commit/79b6ab57))
- feat(api): list dead-lettered events and replay or discard a selection ([`a8ee8171`](https://github.com/ister-app/server/commit/a8ee8171))

### Fixes

- fix(disk): name a scanner by its class and show a token's lifetime in the config ([`bc9e89f0`](https://github.com/ister-app/server/commit/bc9e89f0))
- fix(transcoder): give every rendition of a group a name of its own ([`a1f98a70`](https://github.com/ister-app/server/commit/a1f98a70))

### Run

```sh
docker pull ghcr.io/ister-app/server:6.6.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v6.5.0...v6.6.0

## server v6.5.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `6.5.0` |
| `ghcr.io/ister-app/migrations` | `6.5.0` |

### Features

- feat(transcoder): convert only the audio of a direct stream on request ([`30209e73`](https://github.com/ister-app/server/commit/30209e73))
- feat(transcoder): stop a transcode whose viewer left, paused or is far behind ([`48bcdf69`](https://github.com/ister-app/server/commit/48bcdf69))
- feat(api): shuffle a whole library of shows ([`179f3e3d`](https://github.com/ister-app/server/commit/179f3e3d))

### Fixes

- fix(transcoder): stop the stream-end probe from reading whole files ([`b12660ac`](https://github.com/ister-app/server/commit/b12660ac))

### Other

- refactor(transcoder): resolve the open SonarCloud issues ([`126611e7`](https://github.com/ister-app/server/commit/126611e7))

### Run

```sh
docker pull ghcr.io/ister-app/server:6.5.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v6.4.1...v6.5.0

## server v6.4.1

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `6.4.1` |
| `ghcr.io/ister-app/migrations` | `6.4.1` |

### Fixes

- fix(api): read the answer of the podcast directory, which iTunes labels text/javascript ([`94a92df9`](https://github.com/ister-app/server/commit/94a92df9))

### Other

- perf(api): compress JSON answers for clients that ask for it ([`bea7e25a`](https://github.com/ister-app/server/commit/bea7e25a))

### Run

```sh
docker pull ghcr.io/ister-app/server:6.4.1
```

**Full changelog**: https://github.com/ister-app/server/compare/v6.4.0...v6.4.1

## server v6.4.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `6.4.0` |
| `ghcr.io/ister-app/migrations` | `6.4.0` |

### Features

- feat(transcoder): keep the original audio next to converted video on request ([`4f6c2cfc`](https://github.com/ister-app/server/commit/4f6c2cfc))

### Dependency updates

- fix(deps): update Spring Boot to 4.2.1, PostgreSQL to 19 and Flyway to 13 ([`71833e4e`](https://github.com/ister-app/server/commit/71833e4e))

### Other

- refactor(worker): replace the Feign TMDB client with a Spring HTTP service client ([`e0595bbc`](https://github.com/ister-app/server/commit/e0595bbc))

### Run

```sh
docker pull ghcr.io/ister-app/server:6.4.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v6.3.0...v6.4.0

## server v6.3.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `6.3.0` |
| `ghcr.io/ister-app/migrations` | `6.3.0` |

### Features

- feat(api): let a remote control read and set the playing device's volume ([`c0fab852`](https://github.com/ister-app/server/commit/c0fab852))

### Other

- refactor: clear the SonarCloud findings left after the coverage round ([`f4aa5bb3`](https://github.com/ister-app/server/commit/f4aa5bb3))
- test: cover the photo library, storage and controller code with unit tests ([`df7d2ff7`](https://github.com/ister-app/server/commit/df7d2ff7))
- refactor: resolve the open SonarCloud issues ([`78c769d5`](https://github.com/ister-app/server/commit/78c769d5))
- build: measure coverage over the whole build with one aggregated Jacoco report ([`9f21118c`](https://github.com/ister-app/server/commit/9f21118c))

### Run

```sh
docker pull ghcr.io/ister-app/server:6.3.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v6.2.2...v6.3.0

## server v6.2.2

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `6.2.2` |
| `ghcr.io/ister-app/migrations` | `6.2.2` |

### Dependency updates

- fix(deps): update Spring Boot to 4.2.0 and all other dependencies ([`e094ea6c`](https://github.com/ister-app/server/commit/e094ea6c))

### Run

```sh
docker pull ghcr.io/ister-app/server:6.2.2
```

**Full changelog**: https://github.com/ister-app/server/compare/v6.2.1...v6.2.2

## server v6.2.1

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `6.2.1` |
| `ghcr.io/ister-app/migrations` | `6.2.1` |

### Fixes

- fix(transcoder): look for the segment again before acting on a finished pass ([`39b65c64`](https://github.com/ister-app/server/commit/39b65c64))
- fix(transcoder): wait for a stopped FFmpeg before removing its work directory ([`4a07273a`](https://github.com/ister-app/server/commit/4a07273a))

### Run

```sh
docker pull ghcr.io/ister-app/server:6.2.1
```

**Full changelog**: https://github.com/ister-app/server/compare/v6.2.0...v6.2.1

## server v6.2.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `6.2.0` |
| `ghcr.io/ister-app/migrations` | `6.2.0` |

### Features

- feat(transcoder): start a transcode at the segment a viewer asks for ([`2ae5cbc5`](https://github.com/ister-app/server/commit/2ae5cbc5))

### Run

```sh
docker pull ghcr.io/ister-app/server:6.2.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v6.1.0...v6.2.0

## server v6.1.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `6.1.0` |
| `ghcr.io/ister-app/migrations` | `6.1.0` |

### Features

- feat(photos): photo libraries with per-user ownership, phone backup and shared albums ([`fc2c2184`](https://github.com/ister-app/server/commit/fc2c2184))

### Run

```sh
docker pull ghcr.io/ister-app/server:6.1.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v6.0.3...v6.1.0

## server v6.0.3

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `6.0.3` |
| `ghcr.io/ister-app/migrations` | `6.0.3` |

### Fixes

- fix(upload): name the folder the server may not write instead of a bare path ([`e11b3666`](https://github.com/ister-app/server/commit/e11b3666))

### Run

```sh
docker pull ghcr.io/ister-app/server:6.0.3
```

**Full changelog**: https://github.com/ister-app/server/compare/v6.0.2...v6.0.3

## server v6.0.2

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `6.0.2` |
| `ghcr.io/ister-app/migrations` | `6.0.2` |

### Fixes

- fix(subtitles): link sidecar subtitles regardless of scan order ([`ae70af79`](https://github.com/ister-app/server/commit/ae70af79))
- fix(scanner): publish scan events after the scan transaction commits ([`6b4dd169`](https://github.com/ister-app/server/commit/6b4dd169))

### Dependency updates

- fix(deps): update dependencies, GraalVM 25.5.5.0.3 and the Fedora 45 base image ([`6ca3229c`](https://github.com/ister-app/server/commit/6ca3229c))

### Run

```sh
docker pull ghcr.io/ister-app/server:6.0.2
```

**Full changelog**: https://github.com/ister-app/server/compare/v6.0.1...v6.0.2

## server v6.0.1

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `6.0.1` |
| `ghcr.io/ister-app/migrations` | `6.0.1` |

### Fixes

- fix(scanner): create shows, seasons and episodes race-free ([`aa61125b`](https://github.com/ister-app/server/commit/aa61125b))

### Run

```sh
docker pull ghcr.io/ister-app/server:6.0.1
```

**Full changelog**: https://github.com/ister-app/server/compare/v6.0.0...v6.0.1

## server v6.0.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `6.0.0` |
| `ghcr.io/ister-app/migrations` | `6.0.0` |

### Breaking changes

- feat(docker)!: run the server image as UID 1000 instead of root ([`ae4d1e7e`](https://github.com/ister-app/server/commit/ae4d1e7e))

### Run

```sh
docker pull ghcr.io/ister-app/server:6.0.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v5.7.1...v6.0.0

## server v5.7.1

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `5.7.1` |
| `ghcr.io/ister-app/migrations` | `5.7.1` |

### Fixes

- fix(games): achievement icons no longer count as a game's artwork ([`99c3ac12`](https://github.com/ister-app/server/commit/99c3ac12))

### Run

```sh
docker pull ghcr.io/ister-app/server:5.7.1
```

**Full changelog**: https://github.com/ister-app/server/compare/v5.7.0...v5.7.1

## server v5.7.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `5.7.0` |
| `ghcr.io/ister-app/migrations` | `5.7.0` |

### Features

- feat(games): fetch Steam store artwork for games without any ([`03e0c2ff`](https://github.com/ister-app/server/commit/03e0c2ff))

### Fixes

- fix(transcoder): restart a completed pass whose output was wiped from disk ([`9df66d10`](https://github.com/ister-app/server/commit/9df66d10))
- fix(games): fetch Steam artwork after the GAME_FOUND commit ([`30b14bbd`](https://github.com/ister-app/server/commit/30b14bbd))

### Other

- test(games): serve the Steam artwork from the stub CDN ([`fc0b5126`](https://github.com/ister-app/server/commit/fc0b5126))

### Run

```sh
docker pull ghcr.io/ister-app/server:5.7.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v5.6.0...v5.7.0

## server v5.6.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `5.6.0` |
| `ghcr.io/ister-app/migrations` | `5.6.0` |

### Features

- feat(status): show reading and gaming as activity sessions in now playing ([`87af9da9`](https://github.com/ister-app/server/commit/87af9da9))
- feat(artwork): let admins choose, upload or grab an item's cover and background ([`316299cc`](https://github.com/ister-app/server/commit/316299cc))

### Fixes

- fix: resolve open SonarCloud issues ([`1c9827e6`](https://github.com/ister-app/server/commit/1c9827e6))
- fix(games): drop the patch version a PARAM.SFO carries in its title ([`32598397`](https://github.com/ister-app/server/commit/32598397))
- fix(games): give a changed achievement icon a new image id ([`31b8e854`](https://github.com/ister-app/server/commit/31b8e854))

### Run

```sh
docker pull ghcr.io/ister-app/server:5.6.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v5.5.0...v5.6.0

## server v5.5.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `5.5.0` |
| `ghcr.io/ister-app/migrations` | `5.5.0` |

### Features

- feat(games): drop stale achievement definitions when a client reports a complete set ([`7f662401`](https://github.com/ister-app/server/commit/7f662401))

### Fixes

- fix(http): keep blocking socket reads off virtual threads ([`8cab2996`](https://github.com/ister-app/server/commit/8cab2996))
- fix(build): compile the AOT test sources in a forked javac ([`2d7bf994`](https://github.com/ister-app/server/commit/2d7bf994))

### Dependency updates

- fix(deps): update dependencies ([`3e5edcf1`](https://github.com/ister-app/server/commit/3e5edcf1))

### Run

```sh
docker pull ghcr.io/ister-app/server:5.5.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v5.4.0...v5.5.0

## server v5.4.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `5.4.0` |
| `ghcr.io/ister-app/migrations` | `5.4.0` |

### Features

- feat(analysis): hold segment detection until the upload session finished ([`363e854e`](https://github.com/ister-app/server/commit/363e854e))
- feat(games): manifest version + revalidatable game files for change detection ([`0a8b8a97`](https://github.com/ister-app/server/commit/0a8b8a97))
- feat(games): GAME library type with client-side play, per-user save sync and achievements ([`0bf47952`](https://github.com/ister-app/server/commit/0bf47952))

### Fixes

- fix(games): accept achievement reports without hidden/sortOrder ([`c10ca6a4`](https://github.com/ister-app/server/commit/c10ca6a4))
- fix(test): give the test JVM 2g and stop racing the ROM scan in the game integration test ([`5941d2b9`](https://github.com/ister-app/server/commit/5941d2b9))

### Other

- test(games): cover the games, storage and dispatcher code ([`47891405`](https://github.com/ister-app/server/commit/47891405))
- refactor: resolve the open SonarCloud issues ([`9ad3ce18`](https://github.com/ister-app/server/commit/9ad3ce18))
- perf(analysis): run analysis ffmpeg/ffprobe under nice, own concurrency for segment detection ([`e7e55007`](https://github.com/ister-app/server/commit/e7e55007))
- perf(upload): sync staged bytes once at complete, recover from a shortened part file ([`dbfaed55`](https://github.com/ister-app/server/commit/dbfaed55))
- refactor: resolve the open SonarCloud issues in the games code ([`ce524739`](https://github.com/ister-app/server/commit/ce524739))

### Run

```sh
docker pull ghcr.io/ister-app/server:5.4.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v5.3.0...v5.4.0

## server v5.3.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `5.3.0` |
| `ghcr.io/ister-app/migrations` | `5.3.0` |

### Features

- feat(worker): pace Open Library and Wikipedia calls with RequestPacer ([`126ce77`](https://github.com/ister-app/server/commit/126ce77))
- feat(scheduler): run cluster-wide scheduled jobs on one node per period ([`d86b047`](https://github.com/ister-app/server/commit/d86b047))

### Fixes

- fix(config): virtual threads are a build-time setting, drop the env override ([`8a7ee6b`](https://github.com/ister-app/server/commit/8a7ee6b))
- fix(graphql): keep controller methods on the request thread under virtual threads ([`1c7f0ac`](https://github.com/ister-app/server/commit/1c7f0ac))
- fix(hls): stop waiting requests from holding a pooled database connection ([`3cbb255`](https://github.com/ister-app/server/commit/3cbb255))

### Other

- refactor(playqueue): move watch-status recording into PlayQueueWatchStatusRecorder ([`cea99db`](https://github.com/ister-app/server/commit/cea99db))
- refactor(hls): split segment uploads and shared-tmp read-through out of HlsService ([`a33d9d9`](https://github.com/ister-app/server/commit/a33d9d9))
- docs: drop the finished IMPROVEMENTS.md and the hardcoded image tag example ([`e314e51`](https://github.com/ister-app/server/commit/e314e51))
- ci: fail the build when the integration tests did not run ([`a77fc50`](https://github.com/ister-app/server/commit/a77fc50))

### Run

```sh
docker pull ghcr.io/ister-app/server:5.3.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v5.2.3...v5.3.0

## server v5.2.3

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `5.2.3` |
| `ghcr.io/ister-app/migrations` | `5.2.3` |

### Other

- docs: note the chart's automatic server.config sync ([`3fe3c67`](https://github.com/ister-app/server/commit/3fe3c67))

### Run

```sh
docker pull ghcr.io/ister-app/server:5.2.3
```

**Full changelog**: https://github.com/ister-app/server/compare/v5.2.2...v5.2.3

## server v5.2.2

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `5.2.2` |
| `ghcr.io/ister-app/migrations` | `5.2.2` |

### Other

- chore(config): drop dead logger key app.ister.server.entitiy ([`dc34432`](https://github.com/ister-app/server/commit/dc34432))
- refactor(config): convert Spring .properties files to YAML ([`ae4f92a`](https://github.com/ister-app/server/commit/ae4f92a))

### Run

```sh
docker pull ghcr.io/ister-app/server:5.2.2
```

**Full changelog**: https://github.com/ister-app/server/compare/v5.2.1...v5.2.2

## server v5.2.1

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `5.2.1` |
| `ghcr.io/ister-app/migrations` | `5.2.1` |

### Dependency updates

- fix(deps): update gradle 9.8.1, aws sdk 2.55.14, openapi generator 7.26.0, feign 13.17, flyway image 13.10.0 ([`5fd6d57`](https://github.com/ister-app/server/commit/5fd6d57))

### Run

```sh
docker pull ghcr.io/ister-app/server:5.2.1
```

**Full changelog**: https://github.com/ister-app/server/compare/v5.2.0...v5.2.1

## server v5.2.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `5.2.0` |
| `ghcr.io/ister-app/migrations` | `5.2.0` |

### Features

- feat(auth): optional audience check on access tokens (OIDC_AUDIENCE) ([`dfedf9a`](https://github.com/ister-app/server/commit/dfedf9a))

### Fixes

- fix(api): hide nodes from anonymous getServerInfo and guard root fields ([`29de6e4`](https://github.com/ister-app/server/commit/29de6e4))

### Run

```sh
docker pull ghcr.io/ister-app/server:5.2.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v5.1.1...v5.2.0

## server v5.1.1

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `5.1.1` |
| `ghcr.io/ister-app/migrations` | `5.1.1` |

### Dependency updates

- fix(deps): update gradle 9.8.0, hibernate plugin 7.4.10, aws sdk 2.55.6, flyway 13.8.0 ([`9cb3032`](https://github.com/ister-app/server/commit/9cb3032))

### Other

- ci: build with GraalVM CE 25.4.4.1.1 (innovation 4) ([`b6f7a4e`](https://github.com/ister-app/server/commit/b6f7a4e))
- docs: use Garage in the S3 configuration examples ([`0541180`](https://github.com/ister-app/server/commit/0541180))
- chore: run Garage instead of MinIO as the local S3 server ([`824b528`](https://github.com/ister-app/server/commit/824b528))
- test: run the S3 integration tests against Garage instead of MinIO ([`72e4a93`](https://github.com/ister-app/server/commit/72e4a93))

### Run

```sh
docker pull ghcr.io/ister-app/server:5.1.1
```

**Full changelog**: https://github.com/ister-app/server/compare/v5.1.0...v5.1.1

## server v5.1.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `5.1.0` |
| `ghcr.io/ister-app/migrations` | `5.1.0` |

### Features

- feat(disk): remove music artists nothing refers to after a scan ([`c918e92`](https://github.com/ister-app/server/commit/c918e92))
- feat(disk): split a collaboration artist tag when every performer is known ([`f926cb3`](https://github.com/ister-app/server/commit/f926cb3))

### Other

- refactor(transcoder): trim cue lines with two patterns instead of one alternation ([`2c254ab`](https://github.com/ister-app/server/commit/2c254ab))
- refactor: resolve two SonarCloud findings ([`188af03`](https://github.com/ister-app/server/commit/188af03))

### Run

```sh
docker pull ghcr.io/ister-app/server:5.1.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v5.0.1...v5.1.0

## server v5.0.1

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `5.0.1` |
| `ghcr.io/ister-app/migrations` | `5.0.1` |

### Fixes

- fix(transcoder): cap the bitrate of a transcoded video rendition ([`191e22e`](https://github.com/ister-app/server/commit/191e22e))
- fix(transcoder): strip closed-caption markup from subtitle cues ([`86bcea7`](https://github.com/ister-app/server/commit/86bcea7))

### Run

```sh
docker pull ghcr.io/ister-app/server:5.0.1
```

**Full changelog**: https://github.com/ister-app/server/compare/v5.0.0...v5.0.1

## server v5.0.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `5.0.0` |
| `ghcr.io/ister-app/migrations` | `5.0.0` |

### Breaking changes

- feat(disk)!: drop the subtitle OCR pipeline ([`8f23213`](https://github.com/ister-app/server/commit/8f23213))

### Features

- feat(playqueue): stable media file order and the playing file on the queue ([`5863d7e`](https://github.com/ister-app/server/commit/5863d7e))
- feat(disk): abandoned upload cleanup ([`f55f6d4`](https://github.com/ister-app/server/commit/f55f6d4))
- feat(disk): resumable library upload endpoints ([`3f2894d`](https://github.com/ister-app/server/commit/3f2894d))
- feat(disk): upload preview with real scanner parsers ([`60b9d0e`](https://github.com/ister-app/server/commit/60b9d0e))
- feat(core): report directory writability ([`8aa938b`](https://github.com/ister-app/server/commit/8aa938b))
- feat(core): LibraryWriteStore for local and S3 directories ([`8cf8c71`](https://github.com/ister-app/server/commit/8cf8c71))
- feat(core): library path validator and multipart object store ([`a18fdcf`](https://github.com/ister-app/server/commit/a18fdcf))
- feat(database): upload session tables (V50) ([`dd69e5b`](https://github.com/ister-app/server/commit/dd69e5b))
- feat(transcoder): serve bitmap subtitles as sprite sheets ([`073a077`](https://github.com/ister-app/server/commit/073a077))

### Fixes

- fix(transcoder): number renditions that share a name and language ([`9d1baa3`](https://github.com/ister-app/server/commit/9d1baa3))

### Other

- test(disk): cover upload cleanup and replaced-file publishing ([`7890cd5`](https://github.com/ister-app/server/commit/7890cd5))
- refactor: resolve sonarcloud issues in upload and playqueue code ([`b08c13f`](https://github.com/ister-app/server/commit/b08c13f))
- docs: admin media upload (en+nl) ([`e029b54`](https://github.com/ister-app/server/commit/e029b54))
- refactor(disk): share scanner selection between scan and handler ([`e78b469`](https://github.com/ister-app/server/commit/e78b469))
- refactor(transcoder): keep the subtitle parser helpers with their only user ([`83904c9`](https://github.com/ister-app/server/commit/83904c9))
- refactor: resolve the open SonarCloud issues ([`fb50283`](https://github.com/ister-app/server/commit/fb50283))

### Run

```sh
docker pull ghcr.io/ister-app/server:5.0.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v4.2.1...v5.0.0

## server v4.2.1

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `4.2.1` |
| `ghcr.io/ister-app/migrations` | `4.2.1` |

### Fixes

- fix(disk): stop one single from titling a whole album folder ([`3a33a3d`](https://github.com/ister-app/server/commit/3a33a3d))

### Dependency updates

- fix(deps): update hibernate, graalvm, aws sdk and the flyway image ([`a526eab`](https://github.com/ister-app/server/commit/a526eab))

### Run

```sh
docker pull ghcr.io/ister-app/server:4.2.1
```

**Full changelog**: https://github.com/ister-app/server/compare/v4.2.0...v4.2.1

## server v4.2.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `4.2.0` |
| `ghcr.io/ister-app/migrations` | `4.2.0` |

### Features

- feat(worker): fall back to English texts when TMDB has no translation ([`fa9d2b0`](https://github.com/ister-app/server/commit/fa9d2b0))

### Fixes

- fix(disk): time-box and downscale the blur-hash chunks ([`25d379f`](https://github.com/ister-app/server/commit/25d379f))
- fix(worker): match TMDB titles despite a wrong directory year ([`d470419`](https://github.com/ister-app/server/commit/d470419))
- fix(core): delete a merged movie's credits before its row ([`f5aa746`](https://github.com/ister-app/server/commit/f5aa746))

### Run

```sh
docker pull ghcr.io/ister-app/server:4.2.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v4.1.0...v4.2.0

## server v4.1.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `4.1.0` |
| `ghcr.io/ister-app/migrations` | `4.1.0` |

### Features

- feat(worker): merge duplicate movies on their TMDB id ([`f09b353`](https://github.com/ister-app/server/commit/f09b353))
- feat(api): deadLetterCount query and replayDeadLetters mutation ([`5565c31`](https://github.com/ister-app/server/commit/5565c31))
- feat(disk): clean up orphaned tracks and albums after a scan ([`6a81f54`](https://github.com/ister-app/server/commit/6a81f54))
- feat(disk): accept webm, m4v, flv and avi as video containers ([`e1555b3`](https://github.com/ister-app/server/commit/e1555b3))

### Fixes

- fix(disk): never take a year-like fragment in a file name for a show ([`8f9c551`](https://github.com/ister-app/server/commit/8f9c551))
- fix(disk): resolve the ffmpeg input inside a session ([`9449371`](https://github.com/ister-app/server/commit/9449371))
- fix(disk): widen the ffprobe probe window for PGS subtitle streams ([`9e9648c`](https://github.com/ister-app/server/commit/9e9648c))
- fix(core): dead-letter deterministic handler failures without retrying ([`3b2685c`](https://github.com/ister-app/server/commit/3b2685c))
- fix(worker): TMDB revenue and budget as int64 ([`0673cac`](https://github.com/ister-app/server/commit/0673cac))
- fix(disk): tolerate streams without a codec name ([`d12aec3`](https://github.com/ister-app/server/commit/d12aec3))

### Other

- refactor(core): drop the four events that never had a queue or consumer ([`d4569d4`](https://github.com/ister-app/server/commit/d4569d4))
- chore(disk): log only twenty examples per dry-run cache sweep ([`c98cb28`](https://github.com/ister-app/server/commit/c98cb28))
- perf(disk): analyse audio files outside the database transaction ([`22a2fc6`](https://github.com/ister-app/server/commit/22a2fc6))
- chore(core): silence Jaffree's per-line ffmpeg output in the log ([`8d5bd17`](https://github.com/ister-app/server/commit/8d5bd17))
- perf(disk): analyse media files outside the database transaction ([`e6ea0cd`](https://github.com/ister-app/server/commit/e6ea0cd))
- chore: resolve all open SonarCloud issues ([`b515d76`](https://github.com/ister-app/server/commit/b515d76))

### Run

```sh
docker pull ghcr.io/ister-app/server:4.1.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v4.0.0...v4.1.0

## server v4.0.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `4.0.0` |
| `ghcr.io/ister-app/migrations` | `4.0.0` |

### Breaking changes

- feat!: S3 object storage — libraries in a bucket, attached to several nodes, shared cache and transcode stores ([`626f73d`](https://github.com/ister-app/server/commit/626f73d))

### Features

- feat(api): Directory.servingNode — the node a client streams a directory from ([`d796643`](https://github.com/ister-app/server/commit/d796643))

### Run

```sh
docker pull ghcr.io/ister-app/server:4.0.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v3.5.2...v4.0.0

## server v3.5.2

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `3.5.2` |
| `ghcr.io/ister-app/migrations` | `3.5.2` |

### Dependency updates

- chore(deps): update feign-jackson to v13.15 and setup-java to v6.0.1 ([`34ea9f1`](https://github.com/ister-app/server/commit/34ea9f1))
- chore(deps): update docker.io/flyway/flyway docker tag to v13.6.0 ([`db54443`](https://github.com/ister-app/server/commit/db54443))
- chore(deps): update plugin org.graalvm.buildtools.native to v1.1.12 ([`6d9f664`](https://github.com/ister-app/server/commit/6d9f664))

### Run

```sh
docker pull ghcr.io/ister-app/server:3.5.2
```

**Full changelog**: https://github.com/ister-app/server/compare/v3.5.1...v3.5.2

## server v3.5.1

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `3.5.1` |
| `ghcr.io/ister-app/migrations` | `3.5.1` |

### Fixes

- fix(transcoder): describe transcode work inside a session, not on a detached entity ([`1607011`](https://github.com/ister-app/server/commit/1607011))

### Run

```sh
docker pull ghcr.io/ister-app/server:3.5.1
```

**Full changelog**: https://github.com/ister-app/server/compare/v3.5.0...v3.5.1

## server v3.5.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `3.5.0` |
| `ghcr.io/ister-app/migrations` | `3.5.0` |

### Features

- feat(disk): repair OCR subtitles with hunspell dictionaries ([`2e328d3`](https://github.com/ister-app/server/commit/2e328d3))
- feat(core): helper nodes for transcoding, intro detection and subtitle extraction ([`6a3c121`](https://github.com/ister-app/server/commit/6a3c121))
- feat(disk): repair systematic OCR misreads in extracted subtitles ([`e644c1b`](https://github.com/ister-app/server/commit/e644c1b))
- feat(disk): ship tessdata_best models and make subtitle OCR tunable ([`1c86c10`](https://github.com/ister-app/server/commit/1c86c10))

### Fixes

- fix(status): name the media file behind transcode requests and the disk behind scans ([`085a8db`](https://github.com/ister-app/server/commit/085a8db))
- fix(disk): sweep a season once more after its detection chain ([`3874026`](https://github.com/ister-app/server/commit/3874026))
- fix(worker): serialize podcast refreshes and keep downloads off helper nodes ([`40c33ce`](https://github.com/ister-app/server/commit/40c33ce))
- fix(core): make ffmpeg resume truncated HTTP reads from the owning node ([`55d9c46`](https://github.com/ister-app/server/commit/55d9c46))
- fix(disk): clean every OCR cue, not just the first ([`c6a04d8`](https://github.com/ister-app/server/commit/c6a04d8))
- fix(disk): give each subtitle extraction on a helper its own tmp dir ([`f4de573`](https://github.com/ister-app/server/commit/f4de573))

### Other

- refactor: clear the open SonarCloud issues ([`d5b22ad`](https://github.com/ister-app/server/commit/d5b22ad))
- test(disk): stop asserting a dictionary-version-specific spelling ([`18a7dca`](https://github.com/ister-app/server/commit/18a7dca))
- test(core): cover activity subjects, node facts and the context scope ([`4df244d`](https://github.com/ister-app/server/commit/4df244d))

### Run

```sh
docker pull ghcr.io/ister-app/server:3.5.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v3.4.1...v3.5.0

## server v3.4.1

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `3.4.1` |
| `ghcr.io/ister-app/migrations` | `3.4.1` |

### Fixes

- fix(hls): stop advertising SRT renditions and serve playlists as vnd.apple.mpegurl ([`4926b5f`](https://github.com/ister-app/server/commit/4926b5f))
- fix(hls): smooth AAC timestamps so hls.js stops drifting on jittery sources ([`4cc7e4a`](https://github.com/ister-app/server/commit/4cc7e4a))
- fix(api): return a parent's images in a fixed order on every lookup path ([`3be4b85`](https://github.com/ister-app/server/commit/3be4b85))
- fix(hls): serve segments as a range-capable resource ([`b39c001`](https://github.com/ister-app/server/commit/b39c001))

### Run

```sh
docker pull ghcr.io/ister-app/server:3.4.1
```

**Full changelog**: https://github.com/ister-app/server/compare/v3.4.0...v3.4.1

## server v3.4.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `3.4.0` |
| `ghcr.io/ister-app/migrations` | `3.4.0` |

### Features

- feat(playqueue): shuffle an artist's whole catalogue ([`2af35b7`](https://github.com/ister-app/server/commit/2af35b7))
- feat(settings): default to direct play without transcoding ([`c8df539`](https://github.com/ister-app/server/commit/c8df539))
- feat(disk): sweep idle image thumbnails from the tmp dir ([`508317a`](https://github.com/ister-app/server/commit/508317a))
- feat(disk): serve downscaled artwork from /images/{id}/download?width= ([`495b721`](https://github.com/ister-app/server/commit/495b721))

### Fixes

- fix(disk): downscale artwork in steps instead of one point-sampling jump ([`6965c19`](https://github.com/ister-app/server/commit/6965c19))
- fix(disk): decode JPEGs ImageIO refuses when blur-hashing ([`c73a7e9`](https://github.com/ister-app/server/commit/c73a7e9))
- fix(api): accept the public host as origin on the graphql websocket handshake ([`f825807`](https://github.com/ister-app/server/commit/f825807))

### Other

- chore: clear the open SonarCloud issues ([`d556fcd`](https://github.com/ister-app/server/commit/d556fcd))
- refactor(disk): extract image downscaling into a shared ImageScaler ([`a65fe99`](https://github.com/ister-app/server/commit/a65fe99))

### Run

```sh
docker pull ghcr.io/ister-app/server:3.4.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v3.3.1...v3.4.0

## server v3.3.1

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `3.3.1` |
| `ghcr.io/ister-app/migrations` | `3.3.1` |

### Dependency updates

- chore(deps): update dependencies and return to GraalVM CE 25.3.4.1 ([`aadb304`](https://github.com/ister-app/server/commit/aadb304))

### Run

```sh
docker pull ghcr.io/ister-app/server:3.3.1
```

**Full changelog**: https://github.com/ister-app/server/compare/v3.3.0...v3.3.1

## server v3.3.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `3.3.0` |
| `ghcr.io/ister-app/migrations` | `3.3.0` |

### Features

- feat(comic): rasterize pdf pages server-side on /comic/{id}/page ([`d44e158`](https://github.com/ister-app/server/commit/d44e158))

### Run

```sh
docker pull ghcr.io/ister-app/server:3.3.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v3.2.0...v3.3.0

## server v3.2.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `3.2.0` |
| `ghcr.io/ister-app/migrations` | `3.2.0` |

### Features

- feat(compose): bundle Keycloak and make the reference stack runnable ([`0fc8ee8`](https://github.com/ister-app/server/commit/0fc8ee8))

### Fixes

- fix(worker): make the pre-transcode and rebuild toggles runtime-checkable ([`95427e8`](https://github.com/ister-app/server/commit/95427e8))
- fix(core): align the OIDC_URL fallbacks on the bundled Keycloak ([`0141234`](https://github.com/ister-app/server/commit/0141234))
- fix(disk): accept folder, poster and artist artwork file names ([`e0e6895`](https://github.com/ister-app/server/commit/e0e6895))

### Other

- docs(architecture): record client-side crop as the deliberate design ([`7dcadf7`](https://github.com/ister-app/server/commit/7dcadf7))
- test(disk): cover show directories with a missing closing paren ([`fb33226`](https://github.com/ister-app/server/commit/fb33226))
- docs: refresh the root docs ([`9b284ca`](https://github.com/ister-app/server/commit/9b284ca))
- docs(architecture): add the personal-library and devices chapter ([`7f52fa5`](https://github.com/ister-app/server/commit/7f52fa5))
- docs(architecture): sync the chapters and diagrams with the code ([`11ad5a3`](https://github.com/ister-app/server/commit/11ad5a3))
- docs(admin): correct the role model, queue names and artwork rules ([`693db05`](https://github.com/ister-app/server/commit/693db05))
- docs(admin): add quick-start chapter and renumber the operator guide ([`44fe194`](https://github.com/ister-app/server/commit/44fe194))

### Run

```sh
docker pull ghcr.io/ister-app/server:3.2.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v3.1.0...v3.2.0

## server v3.1.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `3.1.0` |
| `ghcr.io/ister-app/migrations` | `3.1.0` |

### Features

- feat(api): expose the playback history of an album and an artist ([`6c704bc`](https://github.com/ister-app/server/commit/6c704bc))
- feat(api): expose related shows scored on the stored show metadata ([`0484f44`](https://github.com/ister-app/server/commit/0484f44))

### Other

- chore(ci): bump GraalVM CE to 25.3.4.1 ([`4ced710`](https://github.com/ister-app/server/commit/4ced710))
- perf(images): make image downloads cacheable with an ETag ([`a4fb962`](https://github.com/ister-app/server/commit/a4fb962))

### Run

```sh
docker pull ghcr.io/ister-app/server:3.1.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v3.0.0...v3.1.0

## server v3.0.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `3.0.0` |
| `ghcr.io/ister-app/migrations` | `3.0.0` |

### Breaking changes

- feat(api)!: redesign the maintenance flows around scanLibraries/refreshMetadata/rebuildSearchIndex ([`e3bdadb`](https://github.com/ister-app/server/commit/e3bdadb))

### Features

- feat(api): expose extended TMDB metadata over GraphQL ([`d692003`](https://github.com/ister-app/server/commit/d692003))
- feat(worker): fetch extended TMDB metadata (genres, ratings, trailers, extras) ([`cfb83b8`](https://github.com/ister-app/server/commit/cfb83b8))
- feat(database): store extended TMDB metadata on movies, shows and episodes ([`4f5a645`](https://github.com/ister-app/server/commit/4f5a645))
- feat(api): expose hideSubtitlesMatchingAudio over GraphQL ([`c51f19e`](https://github.com/ister-app/server/commit/c51f19e))
- feat(database): store the hide-subtitles-matching-audio setting ([`ed94eda`](https://github.com/ister-app/server/commit/ed94eda))

### Other

- docs: describe the redesigned maintenance flows ([`1770042`](https://github.com/ister-app/server/commit/1770042))
- docs: describe the extended TMDB metadata and its backfill ([`944a432`](https://github.com/ister-app/server/commit/944a432))

### Run

```sh
docker pull ghcr.io/ister-app/server:3.0.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.20.0...v3.0.0

## server v2.20.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.20.0` |
| `ghcr.io/ister-app/migrations` | `2.20.0` |

### Features

- feat(history): per-item playback history with delete and mark-played ([`1ebb8a7`](https://github.com/ister-app/server/commit/1ebb8a7))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.20.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.19.0...v2.20.0

## server v2.19.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.19.0` |
| `ghcr.io/ister-app/migrations` | `2.19.0` |

### Features

- feat(books): fill series and index from album.nfo for audiobook-only books ([`960d45d`](https://github.com/ister-app/server/commit/960d45d))

### Fixes

- fix(transcoder): correct why a boundary is trimmed, and keep the real duration ([`36cec50`](https://github.com/ister-app/server/commit/36cec50))
- fix(transcoder): rebuild playlists cached before the grid was trimmed ([`3e07a30`](https://github.com/ister-app/server/commit/3e07a30))
- fix(transcoder): reconcile a playlist with what its pass wrote, and 404 what is missing ([`5e5fb9c`](https://github.com/ister-app/server/commit/5e5fb9c))
- fix(transcoder): trim the segment grid to the end of each stream ([`7545c54`](https://github.com/ister-app/server/commit/7545c54))

### Other

- docs(transcoding): describe where a stream's segment grid stops ([`0bfc6d7`](https://github.com/ister-app/server/commit/0bfc6d7))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.19.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.18.0...v2.19.0

## server v2.18.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.18.0` |
| `ghcr.io/ister-app/migrations` | `2.18.0` |

### Features

- feat(api): recently added tracks per artist, RECENTLY_ADDED artist queues and dateAdded ([`91a6fcb`](https://github.com/ister-app/server/commit/91a6fcb))

### Dependency updates

- chore(deps): update docker/setup-buildx-action action to v4.3.0 ([`2312d6c`](https://github.com/ister-app/server/commit/2312d6c))
- chore(deps): update docker.io/flyway/flyway docker tag to v13.3.0 ([`8db51a4`](https://github.com/ister-app/server/commit/8db51a4))
- fix(deps): update dependency io.github.openfeign:feign-jackson to v13.14 ([`e601805`](https://github.com/ister-app/server/commit/e601805))
- fix(deps): update dependency org.springframework.cloud:spring-cloud-starter-openfeign to v5.0.3 ([`46f9ab4`](https://github.com/ister-app/server/commit/46f9ab4))
- fix(deps): update dependency com.google.jimfs:jimfs to v1.3.2 ([`4214a04`](https://github.com/ister-app/server/commit/4214a04))
- chore(deps): update plugin org.graalvm.buildtools.native to v1.1.10 ([`86f1f70`](https://github.com/ister-app/server/commit/86f1f70))
- chore(deps): update plugin org.springframework.boot to v4.1.1 ([`b78ce78`](https://github.com/ister-app/server/commit/b78ce78))
- chore(deps): update gradle to v9.7.1 ([`b230483`](https://github.com/ister-app/server/commit/b230483))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.18.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.17.0...v2.18.0

## server v2.17.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.17.0` |
| `ghcr.io/ister-app/migrations` | `2.17.0` |

### Features

- feat(scanner): normalise artist names and credit featured guests ([`4ea606d`](https://github.com/ister-app/server/commit/4ea606d))
- feat(api): expose an artist's tracks and guest appearances ([`959afaf`](https://github.com/ister-app/server/commit/959afaf))

### Fixes

- fix(transcoder): drop embedded subtitle when an extracted copy exists ([`84616cc`](https://github.com/ister-app/server/commit/84616cc))
- fix(sonar): resolve the four open issues ([`88668d8`](https://github.com/ister-app/server/commit/88668d8))
- fix(db): merge duplicate artist rows ([`cac9123`](https://github.com/ister-app/server/commit/cac9123))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.17.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.16.1...v2.17.0

## server v2.16.1

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.16.1` |
| `ghcr.io/ister-app/migrations` | `2.16.1` |

### Fixes

- fix(disk): ship iso-639-3.tab in the native image so OCR languages normalize ([`e58a318`](https://github.com/ister-app/server/commit/e58a318))
- fix(disk): remember failed subtitle extractions so scans stop retrying them ([`d3a6e45`](https://github.com/ister-app/server/commit/d3a6e45))
- fix(disk): bulk-delete segments so re-detection survives the unique index ([`bc07c24`](https://github.com/ister-app/server/commit/bc07c24))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.16.1
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.16.0...v2.16.1

## server v2.16.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.16.0` |
| `ghcr.io/ister-app/migrations` | `2.16.0` |

### Features

- feat(disk): more robust intro detection (detector v4) ([`5fa12fc`](https://github.com/ister-app/server/commit/5fa12fc))

### Fixes

- fix(disk): claim a season before detecting its segments ([`f7b7af9`](https://github.com/ister-app/server/commit/f7b7af9))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.16.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.15.0...v2.16.0

## server v2.15.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.15.0` |
| `ghcr.io/ister-app/migrations` | `2.15.0` |

### Features

- feat(transcoder): publish running transcode passes on the status exchange ([`40d8d1a`](https://github.com/ister-app/server/commit/40d8d1a))
- feat(core): report subject and sub-step on in-flight activity items ([`58f3068`](https://github.com/ister-app/server/commit/58f3068))
- feat(api): expose media segments and autoSkipIntro over GraphQL ([`05124b4`](https://github.com/ister-app/server/commit/05124b4))
- feat(disk): audio-fingerprint intro/outro detection per season ([`6d0c93c`](https://github.com/ister-app/server/commit/6d0c93c))
- feat(database): media file segments table, detector sentinel and autoSkipIntro setting ([`b3caf22`](https://github.com/ister-app/server/commit/b3caf22))

### Fixes

- fix(disk): chunk segment detection to stay under the RabbitMQ consumer timeout ([`d6f4104`](https://github.com/ister-app/server/commit/d6f4104))
- fix(disk): cap intro start to the first half of an episode ([`d498a3c`](https://github.com/ister-app/server/commit/d498a3c))
- fix(disk): ignore near-silent audio in segment detection ([`0353aea`](https://github.com/ister-app/server/commit/0353aea))

### Other

- refactor: resolve the 18 open SonarCloud issues ([`4969b9d`](https://github.com/ister-app/server/commit/4969b9d))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.15.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.14.0...v2.15.0

## server v2.14.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.14.0` |
| `ghcr.io/ister-app/migrations` | `2.14.0` |

### Features

- feat(disk): detect baked-in black bars with cropdetect ([`88eb0fa`](https://github.com/ister-app/server/commit/88eb0fa))

### Fixes

- fix(disk): decode cropdetect samples instead of streamcopying ([`3a3d47b`](https://github.com/ister-app/server/commit/3a3d47b))
- fix(disk): let rescans reach MediaFileScanner.analyze for existing files ([`087a458`](https://github.com/ister-app/server/commit/087a458))
- fix(worker): pace MusicBrainz requests globally to one per second ([`8b52c77`](https://github.com/ister-app/server/commit/8b52c77))
- fix(transcoder): cap sanitized subtitle cues at six seconds ([`5a27ba5`](https://github.com/ister-app/server/commit/5a27ba5))
- fix(transcoder): write each subtitle cue only into its start segment ([`ec761eb`](https://github.com/ister-app/server/commit/ec761eb))
- fix(transcoder): sanitize bogus subtitle cue durations and version the VTT cache ([`0e1f4d6`](https://github.com/ister-app/server/commit/0e1f4d6))
- fix(disk): OCR language fallback and subtitle re-extract on rescan ([`3accf45`](https://github.com/ister-app/server/commit/3accf45))

### Other

- chore: rebuild snapshot image ([`2d6f075`](https://github.com/ister-app/server/commit/2d6f075))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.14.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.13.0...v2.14.0

## server v2.13.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.13.0` |
| `ghcr.io/ister-app/migrations` | `2.13.0` |

### Features

- feat(playqueue): segment-aware watched status and episode duration ([`0058e0c`](https://github.com/ister-app/server/commit/0058e0c))
- feat(api): expose mediaFileParts and real MediaFile.episodes ([`3dc7722`](https://github.com/ister-app/server/commit/3dc7722))
- feat(disk): episode boundaries from mkv chapters and per-episode stills ([`a0ad667`](https://github.com/ister-app/server/commit/a0ad667))
- feat(disk): create and reconcile multi-episode links in the scanner ([`da17c84`](https://github.com/ister-app/server/commit/da17c84))
- feat(disk): parse episode ranges in filenames ([`748b7ef`](https://github.com/ister-app/server/commit/748b7ef))
- feat(database): media_file_episode link table for multi-episode files ([`49731a6`](https://github.com/ister-app/server/commit/49731a6))

### Other

- docs(architecture): multi-episode files ([`32d7886`](https://github.com/ister-app/server/commit/32d7886))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.13.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.12.0...v2.13.0

## server v2.12.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.12.0` |
| `ghcr.io/ister-app/migrations` | `2.12.0` |

### Features

- feat(playqueue): widen the materialized windows for the fit-to-screen player ([`981c5d6`](https://github.com/ister-app/server/commit/981c5d6))
- feat(devices): HANDOFF_QUEUE pull-handoff command with targetDeviceId ([`75782b3`](https://github.com/ister-app/server/commit/75782b3))

### Fixes

- fix(transcoder): unbreak direct play — segmented copy audio, atomic on-demand segments, clean segment boundaries ([`75797ac`](https://github.com/ister-app/server/commit/75797ac))
- fix(disk): re-ingest local album artwork after an album analysis ([`805ba2b`](https://github.com/ister-app/server/commit/805ba2b))
- fix(worker): publish analyze-data events only after the wipe commits ([`0ee996a`](https://github.com/ister-app/server/commit/0ee996a))

### Other

- docs(architecture): document after-commit publishing and cover re-ingest ([`65f11a1`](https://github.com/ister-app/server/commit/65f11a1))
- refactor(core): extract publishAfterCommit into AfterCommitPublisher ([`9bd9ff1`](https://github.com/ister-app/server/commit/9bd9ff1))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.12.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.11.0...v2.12.0

## server v2.11.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.11.0` |
| `ghcr.io/ister-app/migrations` | `2.11.0` |

### Features

- feat: bake last_update frontmatter into the docs zip ([`3795452`](https://github.com/ister-app/server/commit/3795452))
- feat: add a STOP playback command that ends the whole session ([`4abd242`](https://github.com/ister-app/server/commit/4abd242))

### Fixes

- fix: authenticate the async dispatch of streamed responses ([`05be733`](https://github.com/ister-app/server/commit/05be733))
- fix: update the existing movie watch status instead of inserting a row per heartbeat ([`0abec0d`](https://github.com/ister-app/server/commit/0abec0d))
- fix(worker): require an author match when enriching a series book from Wikidata ([`26d60a6`](https://github.com/ister-app/server/commit/26d60a6))
- fix: prefer local-file artwork for the now-playing session card ([`b7d1084`](https://github.com/ister-app/server/commit/b7d1084))

### Dependency updates

- chore(deps): update gradle, sonarqube, setup-graalvm and flyway ([`f92046a`](https://github.com/ister-app/server/commit/f92046a))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.11.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.10.1...v2.11.0

## server v2.10.1

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.10.1` |
| `ghcr.io/ister-app/migrations` | `2.10.1` |

### Dependency updates

- chore(deps): update plugin org.graalvm.buildtools.native to v1.1.8 ([`3574280`](https://github.com/ister-app/server/commit/3574280))

### Other

- refactor: resolve the open SonarCloud issues on new code ([`ac14655`](https://github.com/ister-app/server/commit/ac14655))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.10.1
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.10.0...v2.10.1

## server v2.10.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.10.0` |
| `ghcr.io/ister-app/migrations` | `2.10.0` |

### Features

- feat(api): expose how far a user is in a whole book ([`5550f99`](https://github.com/ister-app/server/commit/5550f99))
- feat(api): relay the repeat mode of a playing session ([`197768b`](https://github.com/ister-app/server/commit/197768b))
- feat(api): list and kick listen-along followers ([`c56b8dc`](https://github.com/ister-app/server/commit/c56b8dc))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.10.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.9.0...v2.10.0

## server v2.9.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.9.0` |
| `ghcr.io/ister-app/migrations` | `2.9.0` |

### Features

- feat(api): report the playing device on playback sessions ([`7fcc611`](https://github.com/ister-app/server/commit/7fcc611))
- feat(api): devices graphql api ([`9241e7e`](https://github.com/ister-app/server/commit/9241e7e))
- feat(api): device command fan-out and presence registry ([`674f19c`](https://github.com/ister-app/server/commit/674f19c))
- feat(api): device registration with per-user install ids ([`8e7d388`](https://github.com/ister-app/server/commit/8e7d388))
- feat(api): cover images for playlists ([`d2b4abc`](https://github.com/ister-app/server/commit/d2b4abc))
- feat(api): start a filter-backed play queue at a chosen item ([`e14ea74`](https://github.com/ister-app/server/commit/e14ea74))

### Fixes

- fix: resolve SonarCloud findings on main ([`d486ed2`](https://github.com/ister-app/server/commit/d486ed2))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.9.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.8.0...v2.9.0

## server v2.8.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.8.0` |
| `ghcr.io/ister-app/migrations` | `2.8.0` |

### Features

- feat(api): per-user playlists with manual items and smart filters ([`3dd4bac`](https://github.com/ister-app/server/commit/3dd4bac))
- feat(api): shared-timeline anchor and /time endpoint for listen-along tight sync ([`914f2f6`](https://github.com/ister-app/server/commit/914f2f6))

### Fixes

- fix(database): register filter records for native-image reflection ([`1f40a92`](https://github.com/ister-app/server/commit/1f40a92))

### Other

- refactor: resolve all open SonarCloud issues ([`8f938e0`](https://github.com/ister-app/server/commit/8f938e0))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.8.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.7.0...v2.8.0

## server v2.7.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.7.0` |
| `ghcr.io/ister-app/migrations` | `2.7.0` |

### Features

- feat(api): listen-along follow mode for play-queue sessions ([`450c038`](https://github.com/ister-app/server/commit/450c038))
- feat(api): play-order input and tests for FILTER play queues ([`7914fcc`](https://github.com/ister-app/server/commit/7914fcc))
- feat(api): custom media filters, saved views and FILTER play queues ([`b159a74`](https://github.com/ister-app/server/commit/b159a74))
- feat(api): add library-wide paged tracks and episodes queries ([`7916870`](https://github.com/ister-app/server/commit/7916870))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.7.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.6.0...v2.7.0

## server v2.6.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.6.0` |
| `ghcr.io/ister-app/migrations` | `2.6.0` |

### Features

- feat(api): expose progressInMilliseconds on the PlayQueue type ([`826f99c`](https://github.com/ister-app/server/commit/826f99c))
- feat(playqueue): support artist ranked-list (ARTIST) play queue sources ([`eeeeeab`](https://github.com/ister-app/server/commit/eeeeeab))

### Fixes

- fix(worker): retry Wikidata series discovery for seriesless books on analyze ([`724f610`](https://github.com/ister-app/server/commit/724f610))

### Dependency updates

- chore(deps): update github actions (actions/setup-java, docker/login-action, graalvm/setup-graalvm) ([`2d97d5a`](https://github.com/ister-app/server/commit/2d97d5a))
- fix(deps): update docker.io/flyway/flyway docker tag to v13.1.0 ([`7ef42af`](https://github.com/ister-app/server/commit/7ef42af))

### Other

- refactor: resolve open SonarCloud issues (S8786, S9016, S2160 exclusion) ([`1873bf8`](https://github.com/ister-app/server/commit/1873bf8))
- chore(renovate): only propose stable fedora releases via endoflife.date ([`dae3bec`](https://github.com/ister-app/server/commit/dae3bec))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.6.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.5.0...v2.6.0

## server v2.5.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.5.0` |
| `ghcr.io/ister-app/migrations` | `2.5.0` |

### Features

- feat: paged rankedX top-lists on Library for the show-all grids ([`617635e`](https://github.com/ister-app/server/commit/617635e))

### Fixes

- fix(worker): accept Wikidata mul labels when matching entities ([`86bf8cc`](https://github.com/ister-app/server/commit/86bf8cc))
- fix(continue-watching): finishing the audiobook completes the book despite a stale epub position ([`c3bd3fe`](https://github.com/ister-app/server/commit/c3bd3fe))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.5.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.4.0...v2.5.0

## server v2.4.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.4.0` |
| `ghcr.io/ister-app/migrations` | `2.4.0` |

### Features

- feat: library discover top-lists, libraryById and library-scoped recentlyWatched ([`6e397f1`](https://github.com/ister-app/server/commit/6e397f1))
- feat: count track plays and expose per-artist top track lists ([`05b1ccf`](https://github.com/ister-app/server/commit/05b1ccf))

### Fixes

- fix: resolve sonar S8947 entity-final and S8786 regex findings ([`24475ea`](https://github.com/ister-app/server/commit/24475ea))

### Dependency updates

- chore(deps): update github actions, flyway v13, fedora 44, rabbitmq 4 and graalvm ce 25.2.4 ([`ea7520f`](https://github.com/ister-app/server/commit/ea7520f))

### Other

- test: satisfy required chapter narrator and podcast enclosure in discover fixtures ([`030e45e`](https://github.com/ister-app/server/commit/030e45e))
- docs: add SEO descriptions and link the published docs site ([`c934859`](https://github.com/ister-app/server/commit/c934859))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.4.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.3.0...v2.4.0

## server v2.3.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.3.0` |
| `ghcr.io/ister-app/migrations` | `2.3.0` |

### Features

- feat: addPlayQueueAlbum mutation to append a whole album to a play queue ([`9624907`](https://github.com/ister-app/server/commit/9624907))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.3.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.2.2...v2.3.0

## server v2.2.2

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.2.2` |
| `ghcr.io/ister-app/migrations` | `2.2.2` |

### Dependency updates

- chore(deps): update gradle plugins and pdfbox ([`a5174dc`](https://github.com/ister-app/server/commit/a5174dc))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.2.2
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.2.1...v2.2.2

## server v2.2.1

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.2.1` |
| `ghcr.io/ister-app/migrations` | `2.2.1` |

### Fixes

- fix(disk): build embedded-cover output path without ternary over nullable id ([`761c5d4`](https://github.com/ister-app/server/commit/761c5d4))
- fix(database): replace entity value-equals with final id-based equals/hashCode ([`b779e11`](https://github.com/ister-app/server/commit/b779e11))
- fix: let cast-credit persons load again under library visibility ([`0134b30`](https://github.com/ister-app/server/commit/0134b30))
- fix(disk): set track artist from artist tag for compilation albums ([`dfa248e`](https://github.com/ister-app/server/commit/dfa248e))
- fix(api): add id tie-breaker to paginated sorts to stop page-boundary duplicates ([`0c8dc63`](https://github.com/ister-app/server/commit/0c8dc63))

### Other

- test: resolve SonarCloud issues in tests ([`8f600cb`](https://github.com/ister-app/server/commit/8f600cb))
- refactor: resolve SonarCloud issues in main sources ([`109ec2a`](https://github.com/ister-app/server/commit/109ec2a))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.2.1
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.2.0...v2.2.1

## server v2.2.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.2.0` |
| `ghcr.io/ister-app/migrations` | `2.2.0` |

### Features

- feat: per-user sharing controls for now-playing and remote control ([`2bb8dd2`](https://github.com/ister-app/server/commit/2bb8dd2))
- feat: add admin role and per-user library visibility ([`bad0a93`](https://github.com/ister-app/server/commit/bad0a93))
- feat(worker): discover book series membership via Wikidata ([`c1a0cd7`](https://github.com/ister-app/server/commit/c1a0cd7))
- feat: record and expose metadata/image source attribution ([`f93f33b`](https://github.com/ister-app/server/commit/f93f33b))
- feat: per-user series reading direction with manga auto-detect ([`e4a2d99`](https://github.com/ister-app/server/commit/e4a2d99))

### Fixes

- fix(disk): stop skipping library directories with dots in their name ([`cfcadfc`](https://github.com/ister-app/server/commit/cfcadfc))
- fix(database): widen source_uri to text on image and metadata ([`b297433`](https://github.com/ister-app/server/commit/b297433))

### Other

- docs: document admins/sharing/attribution, complete config reference, fix stale refs ([`0a602a7`](https://github.com/ister-app/server/commit/0a602a7))
- test: grant admin role to shared integration-test JWT ([`500eb76`](https://github.com/ister-app/server/commit/500eb76))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.2.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.1.1...v2.2.0

## server v2.1.1

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.1.1` |
| `ghcr.io/ister-app/migrations` | `2.1.1` |

### Fixes

- fix(disk): make PDFBox work in the GraalVM native image ([`32bba36`](https://github.com/ister-app/server/commit/32bba36))
- fix(core): log every failed handler attempt with its cause chain ([`3f9db3e`](https://github.com/ister-app/server/commit/3f9db3e))
- fix(core): make comic series and volume creation race-safe ([`791df56`](https://github.com/ister-app/server/commit/791df56))
- fix(disk): follow podcast enclosure redirect chains past the JDK limit ([`5e6a3df`](https://github.com/ister-app/server/commit/5e6a3df))

### Other

- docs(admin): add a per-library-type naming-conventions chapter ([`aef0a2e`](https://github.com/ister-app/server/commit/aef0a2e))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.1.1
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.1.0...v2.1.1

## server v2.1.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.1.0` |
| `ghcr.io/ister-app/migrations` | `2.1.0` |

### Features

- feat(worker): fill a book's series position and original year from Wikidata ([`561f83f`](https://github.com/ister-app/server/commit/561f83f))

### Fixes

- fix(disk): stop nfo re-scans from duplicating metadata rows ([`8fee996`](https://github.com/ister-app/server/commit/8fee996))

### Other

- docs: add bilingual admin and architecture documentation under doc/ ([`679bafb`](https://github.com/ister-app/server/commit/679bafb))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.1.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.0.1...v2.1.0

## server v2.0.1

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.0.1` |
| `ghcr.io/ister-app/migrations` | `2.0.1` |

### Fixes

- fix(podcast): stop losing the initial episode downloads ([`873750b`](https://github.com/ister-app/server/commit/873750b))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.0.1
```

**Full changelog**: https://github.com/ister-app/server/compare/v2.0.0...v2.0.1

## server v2.0.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `2.0.0` |
| `ghcr.io/ister-app/migrations` | `2.0.0` |

### Breaking changes

- refactor(reader)!: remove server-hosted epub reader web app ([`5ecd324`](https://github.com/ister-app/server/commit/5ecd324))

### Features

- feat(worker): make external metadata endpoints configurable ([`369094f`](https://github.com/ister-app/server/commit/369094f))
- feat(disk): server-side downscale for comic page images (?width=) ([`eec0d86`](https://github.com/ister-app/server/commit/eec0d86))
- feat(api): expose MediaFile.format so clients stop sniffing extensions ([`fa80490`](https://github.com/ister-app/server/commit/fa80490))
- feat(comics): COMIC library type with series-first layout, cbz/pdf/epub volumes and comic reader endpoints ([`35bbf0b`](https://github.com/ister-app/server/commit/35bbf0b))
- feat(books): reliable metadata via ISBN-first Open Library, series support and clean titles ([`9b88e32`](https://github.com/ister-app/server/commit/9b88e32))

### Fixes

- fix(comics): close the page ZipFile on every path ([`beb4ea3`](https://github.com/ister-app/server/commit/beb4ea3))
- fix(core): publish entity events after the transaction commits ([`5d16f19`](https://github.com/ister-app/server/commit/5d16f19))
- fix(search): recreate a missing collection on upsert instead of dead-lettering ([`81bab63`](https://github.com/ister-app/server/commit/81bab63))

### Other

- test(transcoder): fix the delayed-mock compile error and tune the delay ([`386b60d`](https://github.com/ister-app/server/commit/386b60d))
- test(transcoder): let mocked passes complete asynchronously in the hand-off test ([`7793bde`](https://github.com/ister-app/server/commit/7793bde))
- test(server): make the library-scan integration tests robust on slow runners ([`cd09af1`](https://github.com/ister-app/server/commit/cd09af1))
- test(transcoder): widen the pass-chain await for slow CI runners ([`12e62d1`](https://github.com/ister-app/server/commit/12e62d1))
- ci: fix the version image tag — lowercase, and set it in both jobs ([`f53379c`](https://github.com/ister-app/server/commit/f53379c))
- docs: document external endpoints, image version tags and the chart e2e ([`ebe3543`](https://github.com/ister-app/server/commit/ebe3543))

### Run

```sh
docker pull ghcr.io/ister-app/server:2.0.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v1.1.0...v2.0.0

## server v1.1.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `1.1.0` |
| `ghcr.io/ister-app/migrations` | `1.1.0` |

### Features

- feat(continue-watching): one entry per book across epub and audiobook ([`5f2bb38`](https://github.com/ister-app/server/commit/5f2bb38))
- feat: add release-year sorting and per-library sort persistence ([`db1aa58`](https://github.com/ister-app/server/commit/db1aa58))

### Fixes

- fix(books): sync release_year column from metadata so sorting matches display ([`2f12093`](https://github.com/ister-app/server/commit/2f12093))
- fix(transcoder): keep pre-transcode resume alive while passes are queued ([`7a0fe26`](https://github.com/ister-app/server/commit/7a0fe26))
- fix(continue-watching): group podcast entries by podcast, not per episode ([`86e5b11`](https://github.com/ister-app/server/commit/86e5b11))

### Run

```sh
docker pull ghcr.io/ister-app/server:1.1.0
```

**Full changelog**: https://github.com/ister-app/server/compare/v1.0.0...v1.1.0

## server v1.0.0

| Image | Tag |
|---|---|
| `ghcr.io/ister-app/server` | `1.0.0` |
| `ghcr.io/ister-app/migrations` | `1.0.0` |

### Fixes

- fix(ci): push an annotated release tag ([`60ff7d7`](https://github.com/ister-app/server/commit/60ff7d7))

### Other

- docs: correct and extend CLAUDE.md ([`34c0287`](https://github.com/ister-app/server/commit/34c0287))
- ci: release nightly from a green main ([`b486932`](https://github.com/ister-app/server/commit/b486932))

### Other changes

- Cache the continue-watching list instead of recomputing it per call ([`307d123`](https://github.com/ister-app/server/commit/307d123))
- Resume an audiobook where the listener actually left off ([`fd85382`](https://github.com/ister-app/server/commit/fd85382))
- Clear the SonarCloud issues on main ([`1a7de6d`](https://github.com/ister-app/server/commit/1a7de6d))
- Store playback settings per user and pre-transcode only what they play ([`6343cf4`](https://github.com/ister-app/server/commit/6343cf4))
- Make the new tests assert what their comments claim ([`d08d86e`](https://github.com/ister-app/server/commit/d08d86e))
- Make the person enrichment reach the people it was written for ([`50ffc82`](https://github.com/ister-app/server/commit/50ffc82))
- Let a finished pre-transcode pass pull in the next one ([`4f3cabe`](https://github.com/ister-app/server/commit/4f3cabe))
- Cover the podcast, book and status code that shipped untested ([`16377ec`](https://github.com/ister-app/server/commit/16377ec))
- Clear the SonarQube findings on the new code ([`38733a8`](https://github.com/ister-app/server/commit/38733a8))
- Give people a biography and a portrait from Wikipedia ([`94abae7`](https://github.com/ister-app/server/commit/94abae7))
- Store each user's podcast episode order server-side ([`531ac6a`](https://github.com/ister-app/server/commit/531ac6a))
- Give two tests the beans the code under test grew ([`7b98073`](https://github.com/ister-app/server/commit/7b98073))
- Resume a book in the same place when switching between audio and text ([`d129670`](https://github.com/ister-app/server/commit/d129670))
- Attach album covers to the album their sibling tracks are on ([`84f35bf`](https://github.com/ister-app/server/commit/84f35bf))
- Route transcode events for cache-directory media files ([`2768909`](https://github.com/ister-app/server/commit/2768909))
- Make watch_status_entity.episode_entity_id nullable everywhere ([`fddfdd6`](https://github.com/ister-app/server/commit/fddfdd6))
- Drop ALL unique constraints in V14, not just the first ([`fe68770`](https://github.com/ister-app/server/commit/fe68770))
- Add book and podcast library support ([`76684fb`](https://github.com/ister-app/server/commit/76684fb))
- Add daily zombie cleanup for image cache and transcode tmp dirs ([`dcc0833`](https://github.com/ister-app/server/commit/dcc0833))
- Serve pre-transcoded segments on playback instead of re-encoding ([`fb9725b`](https://github.com/ister-app/server/commit/fb9725b))
- Fix flaky HLS transcoder tests that failed CI ([`7b79ef7`](https://github.com/ister-app/server/commit/7b79ef7))
- Add remote playback commands for party mode ([`1506c01`](https://github.com/ister-app/server/commit/1506c01))
- Test the paged cast query in CreditController ([`01b1d59`](https://github.com/ister-app/server/commit/01b1d59))
- Add per-user ratings for movies, shows, episodes, albums and tracks ([`4bc284e`](https://github.com/ister-app/server/commit/4bc284e))
- Add paged cast query for a single show, movie or episode ([`aae3e61`](https://github.com/ister-app/server/commit/aae3e61))
- Resolve the SonarCloud issues reported on main ([`8f16921`](https://github.com/ister-app/server/commit/8f16921))
- Treat embedded cover art as audio, not video ([`65e4ccd`](https://github.com/ister-app/server/commit/65e4ccd))
- Add duration and artwork to the playback session heartbeat ([`3afd224`](https://github.com/ister-app/server/commit/3afd224))
- Initialize the directory-node chain before leaving the playlist transaction ([`3e3079b`](https://github.com/ister-app/server/commit/3e3079b))
- Size the Hikari pool for playback bursts and fail faster on exhaustion ([`5dc9f32`](https://github.com/ister-app/server/commit/5dc9f32))
- Publish a registry-based heartbeat when the database is unavailable ([`657f9a5`](https://github.com/ister-app/server/commit/657f9a5))
- Replay the latest status frame to websocket subscribers ([`8197370`](https://github.com/ister-app/server/commit/8197370))
- Pre-generate playlists for audio files at scan time ([`4107349`](https://github.com/ister-app/server/commit/4107349))
- Run HLS DB reads in short transactions and support audio-only playlists ([`bb9c688`](https://github.com/ister-app/server/commit/bb9c688))
- Register native reflection for the status listener's SpEL queue lookup ([`45a6949`](https://github.com/ister-app/server/commit/45a6949))
- Add live server activity and now-playing GraphQL subscriptions ([`282c678`](https://github.com/ister-app/server/commit/282c678))
- Move the nice wrapper out of the world-writable temp dir ([`a60c77c`](https://github.com/ister-app/server/commit/a60c77c))
- Pre-transcode only half-watched items and the next episode ([`627d7b1`](https://github.com/ister-app/server/commit/627d7b1))
- Prefetch the next play queue item in the client's stream settings ([`858f997`](https://github.com/ister-app/server/commit/858f997))
- Give interactive playback absolute priority over background transcodes ([`d7ad2fd`](https://github.com/ister-app/server/commit/d7ad2fd))
- Chunk the blur-hash sweep so it cannot outlive consumer_timeout ([`a97bdcb`](https://github.com/ister-app/server/commit/a97bdcb))
- Derive album identity from the path, never from tags ([`d79b3a6`](https://github.com/ister-app/server/commit/d79b3a6))
- Send a User-Agent when downloading images ([`0ae5d54`](https://github.com/ister-app/server/commit/0ae5d54))
- Enrich music artists with photo and multilingual bio ([`a267877`](https://github.com/ister-app/server/commit/a267877))
- Give music artists a birth year for TMDB-actor linking ([`58da2ad`](https://github.com/ister-app/server/commit/58da2ad))
- Match stylized album titles in MusicBrainz cover lookup ([`1a037d2`](https://github.com/ister-app/server/commit/1a037d2))
- Fix wrong TMDB matches, missing album covers, and orphan music shows ([`f20ef2c`](https://github.com/ister-app/server/commit/f20ef2c))
- Add app-wide language list driving TMDB fetch and multilingual search ([`6590018`](https://github.com/ister-app/server/commit/6590018))
- Defer blur-hash computation out of HandleImageFound (throughput) ([`183ad94`](https://github.com/ister-app/server/commit/183ad94))
- Make Episode.number non-null to fix search union validation ([`fcf9428`](https://github.com/ister-app/server/commit/fcf9428))
- Route downloaded TMDB images by cache directory name, not node name ([`89d188d`](https://github.com/ister-app/server/commit/89d188d))
- TEMP: log deserialized TMDB show poster/backdrop path (diagnostic) ([`ae5bca3`](https://github.com/ister-app/server/commit/ae5bca3))
- Null other_path_file references on metadata/stream delete (fix analyze FK violation) ([`5578d8d`](https://github.com/ister-app/server/commit/5578d8d))
- Create image row even when the blur-hash cannot be computed ([`165e8ef`](https://github.com/ister-app/server/commit/165e8ef))
- Fix blur-hash generation crashing the native image (AWT CMMException) ([`a24da30`](https://github.com/ister-app/server/commit/a24da30))
- Treat TMDB 404 for an episode as no metadata instead of dead-lettering ([`d4410c7`](https://github.com/ister-app/server/commit/d4410c7))
- Avoid lazy association navigation in all remaining event handlers ([`7701e5e`](https://github.com/ister-app/server/commit/7701e5e))
- Avoid lazy collection navigation in MEDIA_FILE_FOUND handler ([`bb90dab`](https://github.com/ister-app/server/commit/bb90dab))
- Disable Hibernate association management to fix MEDIA_FILE_FOUND failures ([`56caec4`](https://github.com/ister-app/server/commit/56caec4))
- Log the cause when dead-lettering a message ([`cc4ca71`](https://github.com/ister-app/server/commit/cc4ca71))
- Fix CI: use valid GraalVM community JDK version 25.0.2 ([`9392148`](https://github.com/ister-app/server/commit/9392148))
- Pin CI GraalVM to community 25.1.3 ([`8d853c1`](https://github.com/ister-app/server/commit/8d853c1))
- Fix HLS audio transcode hang on AAC sources with cover art ([`975a36a`](https://github.com/ister-app/server/commit/975a36a))
- Use fixed listener concurrency to fix broken CI build ([`3e0347c`](https://github.com/ister-app/server/commit/3e0347c))
- Fix redelivery storm that stalled analyze/scan processing ([`323ec7e`](https://github.com/ister-app/server/commit/323ec7e))
- Fix search failing to start in the GraalVM native image ([`197a982`](https://github.com/ister-app/server/commit/197a982))
- Rework play queue: reordering, lazy windowing and seeded shuffle ([`3ffd7b0`](https://github.com/ister-app/server/commit/3ffd7b0))
- Ignore client disconnects during async media responses ([`b8946e2`](https://github.com/ister-app/server/commit/b8946e2))
- Add optional Typesense full-text search ([`e4e2553`](https://github.com/ister-app/server/commit/e4e2553))
- Expose Credit back-references to movie/show/episode ([`deea3e5`](https://github.com/ister-app/server/commit/deea3e5))
- Add person support with TMDB cast credits ([`667bae0`](https://github.com/ister-app/server/commit/667bae0))
- Resolve SonarCloud new-code issues ([`34b52d2`](https://github.com/ister-app/server/commit/34b52d2))
- Upgrade openapi-generator to 7.23.0; drop deprecated config ([`adf0cac`](https://github.com/ister-app/server/commit/adf0cac))
- Pin GitHub Actions to commit SHAs and update to latest versions ([`5c7d86b`](https://github.com/ister-app/server/commit/5c7d86b))
- Update build dependencies and Gradle wrapper to latest versions ([`2129036`](https://github.com/ister-app/server/commit/2129036))
- Pretranscode flow ([`25b0cd9`](https://github.com/ister-app/server/commit/25b0cd9))
- Revert rabbitmq properties ([`592d794`](https://github.com/ister-app/server/commit/592d794))
- Harden the transcoder: fix slot deadlock, timeouts, non-blocking polls ([`6bf0fe9`](https://github.com/ister-app/server/commit/6bf0fe9))
- Centralize shared dependency versions in a Gradle version catalog ([`5ac832a`](https://github.com/ister-app/server/commit/5ac832a))
- Expand README with architecture, configuration and multi-node docs ([`b9f31a3`](https://github.com/ister-app/server/commit/b9f31a3))
- Count dead-lettered events in Micrometer ([`aed570d`](https://github.com/ister-app/server/commit/aed570d))
- Add Dependabot and validate the native image on pull requests ([`eac0460`](https://github.com/ister-app/server/commit/eac0460))
- Add unit tests for worker HandleAlbumFound and HandleArtistFound ([`06a8fea`](https://github.com/ister-app/server/commit/06a8fea))
- Add GraphQL schema-wiring test for ShowController ([`e2ef307`](https://github.com/ister-app/server/commit/e2ef307))
- Boot the full application in an integration test with real containers ([`828d101`](https://github.com/ister-app/server/commit/828d101))
- Add unit tests for HlsSubtitleService and MusicBrainzService ([`89eceb7`](https://github.com/ister-app/server/commit/89eceb7))
- Test repositories against real PostgreSQL; restore Flyway auto-config ([`a3fb2b9`](https://github.com/ister-app/server/commit/a3fb2b9))
- Batch watchStatus lookups, clamp page sizes, batch lazy loading ([`62f53aa`](https://github.com/ister-app/server/commit/62f53aa))
- Fail loudly in event handlers: retry with backoff, then dead-letter ([`6c9a7c5`](https://github.com/ister-app/server/commit/6c9a7c5))
- Split node tokens by capability and refresh before expiry ([`cc23c1b`](https://github.com/ister-app/server/commit/cc23c1b))
- Restrict AMQP deserialization and parameterize RabbitMQ connection ([`f28d4b1`](https://github.com/ister-app/server/commit/f28d4b1))
- Remove unused /transcode/download endpoint ([`eb6d21b`](https://github.com/ister-app/server/commit/eb6d21b))
- Prevent path traversal in transcode upload endpoint ([`d69be50`](https://github.com/ister-app/server/commit/d69be50))
- Add architecture docs and improvement plan ([`1528db6`](https://github.com/ister-app/server/commit/1528db6))
- Batch GraphQL mappings, central error mapping and HLS filename validation ([`c3f6ae4`](https://github.com/ister-app/server/commit/c3f6ae4))
- Music support added ([`48a579e`](https://github.com/ister-app/server/commit/48a579e))
- Transcode on an other node plus pretranscoding ([`8ba2806`](https://github.com/ister-app/server/commit/8ba2806))
- Fix webvtt test ([`3e67759`](https://github.com/ister-app/server/commit/3e67759))
- Improve analyze ([`8363911`](https://github.com/ister-app/server/commit/8363911))
- Fix subtitles utf8 ([`d600616`](https://github.com/ister-app/server/commit/d600616))
- Start hls transcoding through rabbitmq ([`bb080f8`](https://github.com/ister-app/server/commit/bb080f8))
- Hls transcoder v2. Analyze episode/movie and show ([`308635b`](https://github.com/ister-app/server/commit/308635b))
- Custom cluster name ([`cb52012`](https://github.com/ister-app/server/commit/cb52012))
- Added support for movies in graphql ([`673c451`](https://github.com/ister-app/server/commit/673c451))
- Add tests ([`489861a`](https://github.com/ister-app/server/commit/489861a))
- Fix sonarqube issues ([`fd2d963`](https://github.com/ister-app/server/commit/fd2d963))
- Flyway added + Extract entities, repositories and services from core into separate database module ([`0dd6cdf`](https://github.com/ister-app/server/commit/0dd6cdf))
- Sonarqube fixes ([`5018624`](https://github.com/ister-app/server/commit/5018624))
- Multi nodes support ([`52c5da8`](https://github.com/ister-app/server/commit/52c5da8))
- Only create blur hash if not exist ([`e2a5b0e`](https://github.com/ister-app/server/commit/e2a5b0e))
- Added banner with git information ([`4430f86`](https://github.com/ister-app/server/commit/4430f86))
- Fix mockito inline warning ([`3b0f61e`](https://github.com/ister-app/server/commit/3b0f61e))
- Split project in multiple gradle modules ([`fbcb1d5`](https://github.com/ister-app/server/commit/fbcb1d5))
- Dont throw error when metadata isn't found ([`8103f0a`](https://github.com/ister-app/server/commit/8103f0a))
- By analyse also check for missing metadata ([`67341a0`](https://github.com/ister-app/server/commit/67341a0))
- Update jackson 2 -> 3. Reorder dependencies ([`23ec934`](https://github.com/ister-app/server/commit/23ec934))
- Fix native-image and openfeign tmdb client ([`6d0576e`](https://github.com/ister-app/server/commit/6d0576e))
- Fix playqueue DataIntegrityViolationException ([`b647b66`](https://github.com/ister-app/server/commit/b647b66))
- Update spring-boot 4.0 ([`a97de31`](https://github.com/ister-app/server/commit/a97de31))
- Playqueue return max 21 items ([`04f907f`](https://github.com/ister-app/server/commit/04f907f))
- Playqueue keep items in seperate table instead of json ([`9269252`](https://github.com/ister-app/server/commit/9269252))
- Fix scanner with directoryEntityId ([`4491ed0`](https://github.com/ister-app/server/commit/4491ed0))
- BlurHash added + analyze library endpoint ([`0ba0e93`](https://github.com/ister-app/server/commit/0ba0e93))
- Feature optional sorting for shows controller ([`36c302f`](https://github.com/ister-app/server/commit/36c302f))
- - Updated `isUnwatchedOrOld` method in `EpisodeController.java` to check for episodes not watched or older than **300 days** (previously **30 days**). - Modified documentation in `WatchStatusRepository.java` to clarify that recent episodes are filtered based on watch status records updated in the last **150 days**. - Adjusted SQL query in `WatchStatusRepository.java` to include a condition that filters records based on their last updated date for relevant watch status updates. ([`15e4703`](https://github.com/ister-app/server/commit/15e4703))
- Refactor episodesRecentWatched also added next episodes watched older then 30 days ([`3ef1832`](https://github.com/ister-app/server/commit/3ef1832))
- Update depedencies ([`e71662a`](https://github.com/ister-app/server/commit/e71662a))
- Update org.springdoc ([`5b75f18`](https://github.com/ister-app/server/commit/5b75f18))
- Update depedencies ([`eef2af0`](https://github.com/ister-app/server/commit/eef2af0))
- showsRecentAdded return page ([`41e309b`](https://github.com/ister-app/server/commit/41e309b))
- Sort source uri desc ([`80c87c8`](https://github.com/ister-app/server/commit/80c87c8))
- Update depedencies ([`cd5c44e`](https://github.com/ister-app/server/commit/cd5c44e))
- - GetPlayQueue - PlayQueue controller now returns PlayQueue - Scan controller now through Graphql ([`2700bcf`](https://github.com/ister-app/server/commit/2700bcf))
- Update depedencies ([`b0188d4`](https://github.com/ister-app/server/commit/b0188d4))
- Mediafiledownload added ([`d08edd8`](https://github.com/ister-app/server/commit/d08edd8))
- Update spring 3.5.3 and remove native image ([`8e69f00`](https://github.com/ister-app/server/commit/8e69f00))
- Udpate dependencies ([`93d88e2`](https://github.com/ister-app/server/commit/93d88e2))
- Serverinfo controller ([`55f5769`](https://github.com/ister-app/server/commit/55f5769))
- Update dependencies ([`c53d871`](https://github.com/ister-app/server/commit/c53d871))
- Update dependencies ([`7855e4e`](https://github.com/ister-app/server/commit/7855e4e))
- Update dependencies and reflection files ([`8d29aeb`](https://github.com/ister-app/server/commit/8d29aeb))
- Support for playing movies ([`3f1d510`](https://github.com/ister-app/server/commit/3f1d510))
- Fix sorting recent ([`24cb4a5`](https://github.com/ister-app/server/commit/24cb4a5))
- Update dependencies ([`364dba8`](https://github.com/ister-app/server/commit/364dba8))
- Initial movie support (#6) ([`67dd87d`](https://github.com/ister-app/server/commit/67dd87d))
- Remove deleted files from database (#5) ([`5e9b54e`](https://github.com/ister-app/server/commit/5e9b54e))
- Fix reflection ([`5d7cdf1`](https://github.com/ister-app/server/commit/5d7cdf1))
- Rabbitmq (#4) ([`e82e6f4`](https://github.com/ister-app/server/commit/e82e6f4))
- Update spring boot ([`429a42e`](https://github.com/ister-app/server/commit/429a42e))
- Fix tests ([`6471687`](https://github.com/ister-app/server/commit/6471687))
- Update native-image reflection config ([`8294cfa`](https://github.com/ister-app/server/commit/8294cfa))
- Update dependencies ([`e9a75f5`](https://github.com/ister-app/server/commit/e9a75f5))
- Fix eventhandler bugs ([`c5b4caa`](https://github.com/ister-app/server/commit/c5b4caa))
- Native image reflection ([`19d98a1`](https://github.com/ister-app/server/commit/19d98a1))
- Add actuator ([`8bb68a9`](https://github.com/ister-app/server/commit/8bb68a9))
- Transcoding pause (#3) ([`4188ade`](https://github.com/ister-app/server/commit/4188ade))
- Fix scanner (#2) ([`9309b9b`](https://github.com/ister-app/server/commit/9309b9b))
- Float for file size ([`83f4f28`](https://github.com/ister-app/server/commit/83f4f28))
- Get duration (#1) ([`7cc7299`](https://github.com/ister-app/server/commit/7cc7299))
- Specify place of jacoco test report ([`8a94b61`](https://github.com/ister-app/server/commit/8a94b61))
- Install ffmpeg ([`3bb2045`](https://github.com/ister-app/server/commit/3bb2045))
- Start sonarqube cloud ([`026c887`](https://github.com/ister-app/server/commit/026c887))
- Graphql ([`c281184`](https://github.com/ister-app/server/commit/c281184))
- Show only recent episodes from the current user ([`6c1de30`](https://github.com/ister-app/server/commit/6c1de30))
- Add getting metadata from themoviedb.org ([`87b5b6b`](https://github.com/ister-app/server/commit/87b5b6b))
- Fix UniqueConstraint typo ([`f2f8543`](https://github.com/ister-app/server/commit/f2f8543))
- Dockerfile with fontconfig and update docker-compose file ([`17d8596`](https://github.com/ister-app/server/commit/17d8596))
- Put src in gradle subproject ([`c41aa85`](https://github.com/ister-app/server/commit/c41aa85))
- Fix sorting of seasons in show ([`e55fe1d`](https://github.com/ister-app/server/commit/e55fe1d))
- Build native image with docker ([`6b0147b`](https://github.com/ister-app/server/commit/6b0147b))
- Update gradle-publish.yml ([`ce33bf1`](https://github.com/ister-app/server/commit/ce33bf1))
- Create gradle-publish.yml ([`f33885e`](https://github.com/ister-app/server/commit/f33885e))
- Multiple disk support and database scheme with unique constraints ([`89a590b`](https://github.com/ister-app/server/commit/89a590b))
- Added keep track of watch status ([`7b12ea7`](https://github.com/ister-app/server/commit/7b12ea7))
- Initial playqueue support ([`2eb169a`](https://github.com/ister-app/server/commit/2eb169a))
- LICENSE GPLv3 ([`3213687`](https://github.com/ister-app/server/commit/3213687))
- OIDC added ([`6a863f9`](https://github.com/ister-app/server/commit/6a863f9))
- Optimize ffmpeg commands with -ss before input ([`6836740`](https://github.com/ister-app/server/commit/6836740))
- Order episodes for season ([`86ca6df`](https://github.com/ister-app/server/commit/86ca6df))
- Save duration of mediafile ([`1439044`](https://github.com/ister-app/server/commit/1439044))
- Fix native image missing font config ([`98d2e57`](https://github.com/ister-app/server/commit/98d2e57))
- Support for srt subtitle files ([`51e80f7`](https://github.com/ister-app/server/commit/51e80f7))
- Scanner package splitted in multiple sub packages ([`9002fad`](https://github.com/ister-app/server/commit/9002fad))
- Scanner refactored with PathObject ([`c319c10`](https://github.com/ister-app/server/commit/c319c10))
- Re-enable mediafile check ([`6df7c62`](https://github.com/ister-app/server/commit/6df7c62))
- Typo in ghcr ([`e73d681`](https://github.com/ister-app/server/commit/e73d681))
- Entities notnull en superbuilder ([`440c49f`](https://github.com/ister-app/server/commit/440c49f))
- Native image and docker-compose ready ([`45ebe6b`](https://github.com/ister-app/server/commit/45ebe6b))
- NFO file support ([`699d903`](https://github.com/ister-app/server/commit/699d903))
- Use prostgres db ([`da57288`](https://github.com/ister-app/server/commit/da57288))
- Analyze and scanner seperated and thumbnail generated ([`4c2daab`](https://github.com/ister-app/server/commit/4c2daab))
- Added initial work ([`e4ea3e5`](https://github.com/ister-app/server/commit/e4ea3e5))
- Git initial ([`ff17957`](https://github.com/ister-app/server/commit/ff17957))

### Run

```sh
docker pull ghcr.io/ister-app/server:1.0.0
```

