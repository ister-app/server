---
description: "Diagnosing an Ister media server as an admin: dead-lettered events, why a file is missing or does not play, node health, effective configuration and consistency reports."
---

# Diagnostics

The tools in this chapter answer "what went wrong, and where?" from the API, so that you do not
need `kubectl`, `psql` or `rabbitmqctl` for routine triage. All of them are **admin only**.

## Dead-lettered events

An event whose handler keeps failing ends up in the dead-letter queue
([Maintenance and troubleshooting](07-maintenance-and-troubleshooting.md)). Three GraphQL
operations work on that queue:

| Operation | What it does |
| --- | --- |
| `deadLetters(limit)` | Lists the waiting events, oldest first (default 100, at most 1000): id, event type, the queue it failed on, the error message and stack trace, when it happened, and the event's JSON payload. Reading changes nothing. |
| `replayDeadLetters(filter)` | Sends events back to the queue they failed on. Without a filter: all of them. |
| `discardDeadLetters(filter)` | Throws events away for good, for example events for media that has been removed since. An empty filter (`{}`) selects everything. |

A filter has three optional conditions, `ids`, `eventType` (for example `MovieFoundData`) and
`queue`; an event must meet every condition that is set. A typical round:

```graphql
query { deadLetters(limit: 50) { id eventType queue errorMessage occurredAt payload } }

mutation { replayDeadLetters(filter: { eventType: "EpisodeFoundData" }) }

mutation { discardDeadLetters(filter: { ids: ["5d0c…"] }) }
```

Things to know:

- Stack traces and payloads are cut off at 8000 characters in the list; the queue keeps the whole
  message.
- Events that were dead-lettered by an older server version carry no id and no time. They get a
  hash of their payload as id, so two such events with an identical payload share one and are
  selected together.
- A selective replay or discard takes every waiting event off the queue once and puts the ones
  it was not asked about back at the end, in their original order. Do not run two of them at the
  same time.
- An event that fails again after a replay simply dead-letters again, with a new id.

## Why is this file not in the library?

`GET /admin/diagnostics/path` follows one path from the storage to the metadata of the item it
became. It is a REST call with your admin bearer token, like the upload, and it changes nothing.
Name the file in one of three ways:

| Parameters | Meaning |
| --- | --- |
| `path=/mnt/films/Painted (2021)/Painted (2021).mkv` | The path as the server stores it (for S3: `s3://bucket/key`). The library directory is found from it. |
| `directoryId=…&path=Painted (2021)/Painted (2021).mkv` | A path relative to one directory. |
| `mediaFileId=…` | A file you only know by its id, for example from a dead letter. |

```bash
curl -G -H "Authorization: Bearer $TOKEN" https://ister.example/admin/diagnostics/path \
     --data-urlencode "path=/mnt/films/Painted (2021)/Painted (2021).mkv"
```

How to read the answer:

| Field | What it tells you |
| --- | --- |
| `file` | Whether the file is on the storage, its size and modification time. Missing when `storageChecked` is `false`: this node does not hold the directory. Ask `servingNodeUrl` instead. |
| `scan.outcome` | `PICKED_UP`: a scan takes the file, `scan.scanners` says which scanner and `scan.recognition` what was read from the path (title, year, season, episode, artist, …). `FOLDER_NOT_SCANNED`: the scan stops at the folder in `scan.prunedAt`, usually because its name does not fit the layout in [Naming conventions](08-naming-conventions.md) (a show folder without a year, a dot-folder). `UNSUPPORTED_FILE`: no scanner of this library type takes this kind of file here. `GAME_TREE_FILE`: a file inside a PS3 or Steam game, which has no row of its own. For a folder: `FOLDER_SCANNED` or `FOLDER_NOT_SCANNED`. |
| `rows` | What the database has for the path: the media file (with its number of streams: `0` means it was never analysed), an image, a subtitle or NFO, a photo, or a folder-form game. Missing altogether: no scan registered the file. |
| `item` | The movie, episode, track, book, chapter, podcast episode or game the file belongs to, with one `metadata` entry per language and the number of `images` per type. An empty `metadata` list means the metadata fetch never succeeded. |
| `deadLetters` | Failed events that mention this path or one of the ids above (at most 20, from the first 1000 in the queue). |

Typical readings: `PICKED_UP` without `rows` means the file was added after the last scan, so
run `scanLibraries`. `rows` without `item.metadata` and with `deadLetters` means the fetch
failed; the error is in the dead letter. `file.exists: false` with `rows` means the file was
removed or renamed and the row is a leftover.

For a photo library the answer stops at the row: photos belong to their owner, and an admin gets
no look at their content here either.

## Why does this file not play, or play slowly?

Two GraphQL sources show what the transcoder is doing.

**The activity snapshot** (`serverActivitySnapshot`, and live through the `serverActivity`
subscription) has three transcoder fields:

| Field | What it tells you |
| --- | --- |
| `transcodes` | The passes that run now, on every node: file, quality, `background` (pre-transcoding) or not, the segment it began at (`startSegment`), the highest one it delivered (`lastSegment`) and how many (`segments`). |
| `transcodeCapacity` | Per node: `fileSlotsInUse` of `fileSlots`, the number of `passThreads`, and `passesWaiting`. Waiting passes with every slot in use mean the node is full: playback has to wait for another file to finish. |
| `endedTranscodes` | The passes that ended most recently (20 per node), newest first, with an `outcome` and a `reason`. |

The outcomes: `FINISHED` is the normal end. `STOPPED` means nobody needed the output any more;
the reason says whether the viewer left, paused too long, moved to another part of the file, or
the pass was too far ahead. `PREEMPTED` means it made room for interactive playback. `FAILED`
carries FFmpeg's message (a timeout, a stall, an unreadable input).

**One file** is `transcodeState(mediaFileId)`, admin only:

```graphql
query {
  transcodeState(mediaFileId: "…") {
    nodeName localFiles sharedTmp masterPlaylist legacyTiming viewers
    renditions { rendition seekable done segmentsAdvertised segmentsPresent segmentsShared
                 missing { from to } activeStarts }
    running { nodeName quality startSegment lastSegment }
    ended { nodeName quality outcome reason endedAt }
  }
}
```

The file counts are those of the node that answers (`nodeName`) and, with a shared tmp store, of
that store (`segmentsShared`). In a multi-node setup without one, ask the node the player talks
to. How to read it:

- `masterPlaylist: false` and no renditions: the file was never requested here, or its output
  was cleaned up. Nothing is wrong yet.
- `missing` lists the stretches a viewer would have to wait for; `activeStarts` shows whether a
  pass is on its way to fill one. A hole with no pass and a `FAILED` entry under `ended` is the
  failure to look at.
- `legacyTiming` set: range passes were switched off for this file because a pass did not land
  where it should. The file still plays, but every pass runs from the start, so seeking far
  ahead is slow. The text is the measured mismatch.
- `seekable: false` on every rendition without `legacyTiming`: the container or its timing does
  not allow passes from halfway (see the transcoding settings in
  [Configuration](03-configuration.md)).

## Running one step again for chosen items

`scanLibraries` skips every file that already has its row, and the refresh mutations first throw
away what an item has. `republishEvent(eventType, ids)` does neither: it publishes one event again
for the items you name, and the handler runs as it does for a newly found item.

```graphql
mutation {
  republishEvent(eventType: EPISODE_FOUND, ids: ["…", "…"]) { published notFound unsupported }
}
```

| `eventType` | The ids are | What runs again |
| --- | --- | --- |
| `MOVIE_FOUND`, `SHOW_FOUND`, `EPISODE_FOUND` | movie, show, episode ids | The TMDB fetch: metadata per language, artwork, credits. |
| `PERSON_FOUND`, `ALBUM_FOUND` | person, album ids | The MusicBrainz and Wikipedia fetch. |
| `BOOK_FOUND`, `COMIC_SERIES_FOUND`, `GAME_FOUND` | book, comic series, game ids | The Open Library, Wikidata or game metadata fetch. |
| `MEDIA_FILE_FOUND` | media file ids | The analysis of the file: streams, duration, crop, embedded subtitles; the tags of an audio file; the contents of an epub or comic archive. |
| `DETECT_SEGMENTS` | season ids | Intro and outro detection for the season. |

At most 1000 ids per call. The answer counts what was `published`, lists the ids that have no
row (`notFound`, nothing is published for those) and the ids whose row has no such event
(`unsupported`: a game's file, a downloaded podcast episode, a season without files).

The item events also queue a search-index update for the item. The work itself is asynchronous:
follow it in the activity view, and look in the dead letters when an item stays as it was. Where
to find the ids: `path` diagnosis above gives the media file and item id of a path, and every
item's id is in the URL of its detail page in the player.

## Node health and effective configuration

**What every node reports about itself** is in `nodeInfo` of the activity snapshot
(`serverActivitySnapshot { nodes { nodeName nodeInfo { … } } }`), next to host, uptime and disk
space:

| Field | What it tells you |
| --- | --- |
| `version` | The build the node runs. Two nodes on different versions after a deploy are visible here. |
| `ffmpegMajorVersion` | The node's FFmpeg. Below 9 (or `-1`, not recognisable) the node only starts with the version check switched off, and then every transcode pass runs from the start of the file. |
| `dbPool` | The database connection pool: `active`, `idle` and `waiting` of `max` when the node last reported, plus `peakActive` and `peakWaiting` since the report before. A `peakWaiting` above zero means requests had to wait for a connection: the pool was exhausted. Raise `DB_POOL_SIZE`, or look for what holds the connections (many helper downloads at once, for example). |

**Cluster-wide scheduled jobs** (the ones that run once for all nodes, such as the nightly
continue-watching rebuild and the podcast refresh) are in `scheduledJobRuns { name lastRunAt }`.
A job that is missing has never run; one whose last run is long ago is not being claimed by any
node.

**The configuration a node really runs with** is `GET /admin/config` on that node, with your
admin bearer token:

```bash
curl -H "Authorization: Bearer $TOKEN" https://node-1.example/admin/config
```

The answer lists every `app.ister.*` setting and the connection settings (database URL,
RabbitMQ host, OIDC issuer), each with its resolved `value` and the `source` it comes from: the
name of a YAML file, `systemEnvironment` for an environment variable, `systemProperties` for a
`-D` flag. That is how you check an override: when you set a variable and the source still
names the YAML file, the variable did not reach the process, or its name is not the one the
setting reads. Passwords, secrets, tokens and keys are shown as `******`, and so is a password
inside a URL.

One limit to keep in mind: in the native image a few switches are fixed when the image is
built: anything that decides whether a component exists at all, `spring.threads.virtual.enabled`
for one. Such a value is shown as configured, but changing it at run time has no effect.

## What is incomplete in the library?

`consistencyReport(check, libraryId, limit)` lists what a scan and metadata fetch left
incomplete. `total` counts every finding; `items` holds the first `limit` (default 100, at most
1000), each with `type`, `id`, `title` and sometimes a `detail`. Leave `libraryId` out to look at
all libraries.

```graphql
{ consistencyReport(check: ITEMS_WITHOUT_METADATA, limit: 50) { total items { type id title detail } } }
```

| Check | Finds | What to do about it |
| --- | --- | --- |
| `ITEMS_WITHOUT_METADATA` | Movies, shows, episodes, albums and books without any metadata: the fetch never succeeded, or found no match. | Check the name against the [naming conventions](04-libraries-and-media-layout.md), look for a dead letter, then `refreshMetadata` or `republishEvent` for those ids. |
| `ITEMS_WITHOUT_ARTWORK` | Movies, shows, albums and books without a single image. | The same: a metadata refresh fetches artwork too. |
| `MEDIA_FILES_WITHOUT_STREAMS` | Movie and episode files whose analysis never completed; `detail` is the path. Such a file cannot be played. | The next library scan asks for the analysis again (once per file until the server restarts). Right away: `republishEvent(eventType: MEDIA_FILE_FOUND, ids: […])`; when it fails again the file is probably damaged, and the dead letter says why. |
| `DUPLICATE_TMDB_IDS` | Movies or shows that share a TMDB id with another one in the same library; `detail` names the id. | Two folders for one title: rename or merge the folders. (Two movies are merged automatically when the second one is matched; what is left here was matched before that existed, or is a show.) |

Photo libraries are not in these reports: their content belongs to their owners.

## What did the maintenance jobs find?

`maintenanceRuns` gives the outcome of the last run of each maintenance job per directory, so
that you do not have to search the log of the node that ran it:

```graphql
{ maintenanceRuns { job directoryName nodeName ranAt dryRun affected bytes kept examples error } }
```

| Job | `affected` | `kept` |
| --- | --- | --- |
| `CACHE_CLEANUP` | Files in the cache directory that no row references. With `dryRun: true` they were only counted; `bytes` is what removing them frees. | Files that are referenced, or too young to judge. |
| `MISSING_FILES` | Rows (media files, images, subtitles and other files) of a library directory whose file is no longer on the storage. | Rows whose file is there. |

| `SCHEDULED_TASK` | Nothing: this row says that a scheduled job ended in an exception. `directoryName` holds the job (`Class.method`) and `error` the failure with its root cause. The first run that succeeds again clears the error. | Nothing. |

A `SCHEDULED_TASK` row with an `error` is a job that does not do its work on that node: a
cleanup, a refresh or a check that silently stopped. It is worth a look after every upgrade.

`examples` names up to fifty of the affected paths. This is the way to judge the cache cleanup
before you switch off its dry-run ([Maintenance](07-maintenance-and-troubleshooting.md)): look
at `affected`, `bytes` and the examples after a night.

**The missing-files check** runs weekly (Sunday 05:00, `MISSING_FILES_CHECK_CRON`; `-` switches
the schedule off) on the node that holds the directory, and you can start it for one directory:

```bash
curl -X POST -H "Authorization: Bearer $TOKEN" \
  "https://node-1.example/admin/diagnostics/missing-files?directoryId=<directory id>"
```

The call returns at once (`{"started": true}`); the outcome appears in `maintenanceRuns` when the
check is done. It must go to a node that holds the directory's storage, otherwise it answers 400.
The check **only reports, it deletes nothing**: a file that was renamed by hand leaves a row
behind that a scan does not remove, and what to do with such a row is your decision. When the
whole directory is unreachable (a disk that is not mounted) the run reports that as its `error`
instead of calling every file missing.
