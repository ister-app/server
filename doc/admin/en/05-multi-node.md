---
description: "Run Ister as a multi-node self-hosted media server cluster: shared database and broker, directory-scoped work routing and helper nodes for transcoding, intro detection and subtitle extraction."
---

# Multi-node

One Ister deployment can span several servers ("nodes"). Typical reasons: media spread over
machines in different rooms, or a beefy machine doing the transcoding for a NAS that stores the
files. All nodes share **one PostgreSQL database and one RabbitMQ broker**; clients can talk to
any node.

## The concept

Every node runs the **same application image** with the same database/RabbitMQ settings, and
differs only in:

- `app.ister.server.name` — unique per node (this name is also used to build the node's
  cache-directory queue, see below)
- `app.ister.server.url` — how clients *and the other nodes* reach it
- `app.ister.cluster.name` — identical on every node
- the `app.ister.disk.directories[n].*` entries for the disks **this** node physically has

Startup validates the multi-node configuration, and a conflict is fatal: a directory name that is
already claimed by another node throws
`IllegalStateException: Directory <name> name is already used by an other node` and the node
**refuses to start**. So when a newly joined node dies immediately, check its log for this message
first.

## How work is routed

Most background work queues are **directory-scoped**: the queue name carries the directory name
(e.g. `app.ister.server.TranscodeRequested.disk1`), and each node only listens on the queues
for directories it owns. So when a client asks any node for a stream, the transcode request
lands on the node that holds the source file — no shared filesystem needed. This is also why
directory names must be unique across the cluster.

Besides its library directories, every node listens on one **cache-directory queue** named
`<serverName>-cache-directory` (created at startup; podcast downloads, for example, route through
it so the audio lands on the right node's cache). The routing key is the server *name*, so
`app.ister.server.name` must be cluster-unique too, not just for display.

When node A transcodes for a playback session served by node B, A pushes each finished HLS
segment to B via `POST /transcode/upload/{id}/{fileName}`, authenticated with short-lived
**node tokens** that the nodes issue and refresh among themselves automatically (refreshed every
12 hours). You configure nothing for this beyond correct `app.ister.server.url` values — but
those URLs must be reachable node-to-node, not just from your browser.

## Helper nodes

Every node stays responsible for its own directories. On top of that, a powerful node can
**help** other nodes with the CPU-heavy job families — it does not need to own any media itself:

| Job | What it covers |
| --- | --- |
| `TRANSCODE` | HLS (pre)transcoding |
| `DETECT_SEGMENTS` | intro/outro detection (audio fingerprinting) |
| `SUBTITLES` | extraction of embedded text subtitles to SRT (DVD/Blu-ray bitmap subtitles need no job: they are served as pictures at playback time) |

List the directory names the helper should serve, and optionally which jobs:

```yaml
app:
  ister:
    helper:
      disks:
        - name: server-1-disk1-tv
        - name: server-1-disk1-movies
          jobs: DETECT_SEGMENTS,SUBTITLES
      # default job set for disks without their own "jobs" (default: all three)
      jobs: TRANSCODE,DETECT_SEGMENTS,SUBTITLES
```

The helper then consumes the **same queues** as the owner for those directories, and RabbitMQ
shares the work between them one message at a time — the faster node simply takes more. The
helper reads the source file over HTTP from the owner (a tokenized download with byte ranges, so
seeking stays cheap); intro detection writes only database rows, and an extracted subtitle is
uploaded into the owner's cache directory, where the owner serves it as if it had made it itself.
Nothing beyond correct `app.ister.server.url` values is needed for that, but the helper needs the
same tools as any node (ffmpeg, mkvextract) — use the same image.

An owner that should not spend its own CPU on a job family at all can hand it off entirely:

```yaml
# on the owning node
app:
  ister:
    helper:
      offload-jobs: DETECT_SEGMENTS,SUBTITLES
```

A helper also consumes the cluster-wide worker queues (metadata, podcast refresh, search
indexing) like any node, but never keeps podcast downloads itself: it hands those to the node
that serves the libraries, and it does not schedule podcast refreshes.

Its queues for those jobs are still declared and filled, but only consumed by helpers. If no
helper is up, the work simply waits on the queue (visible as queue depth on the cluster page) —
nothing is lost, and nothing runs until a helper appears. Transcoding for the node's own cache
directory (podcast downloads) is never offloaded.

Outside the three job families, `app.ister.events.disabled` (`APP_ISTER_EVENTS_DISABLED`, a
comma-separated list of event types such as `MOVIE_FOUND,SHOW_FOUND`) makes a node leave those
events alone altogether. The same holds as for offloading: the messages wait until some node
consumes them, so only disable an event on every node when something else handles it.

Watch the spelling of the `disks[n].name` values: they are used verbatim as queue names. Startup
looks each one up in the cluster's directories and logs a **warning** for a name it does not know
(it does not fail: the owning node may simply not be up yet). A misspelled name leaves the helper
listening on a queue nobody publishes to.

`app.ister.transcoder.disks[n].name` from earlier versions is still honoured (it maps to helper
disks with the `TRANSCODE` job only and, as before, replaces the node's own directories for
transcoding) and logs a deprecation warning; move it to `app.ister.helper.disks`.

## A computer that joins to transcode

A helper node is a full node: it needs the database, the broker and an address the other nodes
reach. A desktop has none of that, and does not need it. Somebody who is signed in to the cluster
can add **their own computer** from the Girens desktop app (Preferences → Server → *Add this
computer for transcoding*), and from then on that computer runs FFmpeg for the cluster while the
app is open.

How it works:

- The app asks the node for a place in the cluster (`POST /computers`) with the login of its user
  and gets a token for the computer. The computer of an administrator is in at once; that of
  anybody else waits until an administrator lets it in, under Server management in Girens or with
  `POST /computers/{id}/approve`. Removing it (`POST /computers/{id}/delete`) makes the token
  worthless.
- The computer then asks the node for work (`POST /agent/work`, a request the node holds until
  there is some). Every connection is made **by the computer**: it can sit behind a home router,
  and needs no address, database or broker.
- The node keeps the whole transcode: which segments to make, where they go, who is watching.
  Only the FFmpeg process moves. When a pass starts FFmpeg and a computer is free, the node hands
  it the argument list; the computer reads the source from the node over HTTP (with byte ranges),
  and sends every segment back as soon as FFmpeg has finished it. The pass finds the segments in
  its work directory as if FFmpeg had run beside it.
- When no computer is free, when none takes the run within two seconds, or when the computer
  fails before its first segment, FFmpeg runs on the node as always. A computer that disappears
  halfway fails that pass, exactly as a crashed FFmpeg would; the next request starts a new one.

What a computer does **not** take, and so stays on the node:

- runs that use the hardware of the node (VAAPI, NVENC): the arguments name its devices;
- runs that read more than the source, such as burning subtitles in;
- runs that need an encoder the computer's FFmpeg lacks — it tells the node which it has;
- everything that is no transcode pass: analysis, intro detection, subtitle extraction.

The computer helps the node it is signed in to. In a cluster of several nodes behind different
addresses it takes the FFmpeg runs of that one node; in a cluster behind one address it takes
those of whichever node answers. The node must be reachable from the computer at the address its
user signs in at, and both need FFmpeg 9 or newer.

The same binary is the computer's side: `APP_ISTER_MODE=agent` with `APP_ISTER_AGENT_SERVER`
(the address of the cluster) and `APP_ISTER_AGENT_TOKEN`. `APP_ISTER_AGENT_RUNS` sets how many
FFmpeg runs it takes at once (default 1), `APP_ISTER_AGENT_WORKDIR` where FFmpeg writes before
the segments are sent. Girens sets all of this; it is listed here for whoever wants to run one on
a machine without the app.

## S3 directories: attached nodes

A directory in an S3 bucket ([Object storage](10-object-storage.md)) breaks the one-owner rule on
purpose: it has no owning node, and every node that lists it — same name, same connection, same
prefix — is *attached* to it and consumes its queues alongside the others. Scanning, analysis,
transcoding and streaming of that directory are shared work, so adding a node is the way to add
capacity; helper entries are not needed for it. With the shared cache and transcode stores enabled
as well, the segment push described above is replaced by publishing to the bucket, which every
node reads back from.

## Worked example

`docker-compose-nodes-local.yml` in the repository runs a complete three-node cluster against
one database and broker:

- **server-1** — owns six directories (shows, movies and music over two disks)
- **server-2** — a second full node with its own disks
- **helper-1** — no directories, only `app.ister.helper.disks[n]` entries naming server-1's
  disks: it transcodes for server-1 and does its intro detection and subtitle extraction, which server-1
  offloads entirely (`APP_ISTER_HELPER_OFFLOAD_JOBS`)

All three nodes have VAAPI hardware acceleration enabled in the example — transcoding can land on
any of them, so hardware acceleration is worth configuring on every node that transcodes.

Points to copy from it: each node has its **own** `CACHE_DIR`, its own published port and a
`server.url` using a real LAN IP (not `localhost` — the other nodes must reach it), while
`APP_ISTER_CLUSTER_NAME` is the same everywhere.

## Operational notes

- The client's cluster page (Settings → Cluster) shows every node and its health — the fastest
  "is everything up?" check.
- Scans, metadata and cleanup run per node for the directories it owns; you trigger `scanLibraries`
  once and each node picks up its share.
- Cluster-wide scheduled jobs (the nightly continue-watching rebuild, the hourly podcast
  refresh) fire on every node but run once: the first node to claim the job in the
  `scheduled_job_run` table queues the work, the others skip that period. Nothing to configure;
  the claim lasts shorter than the cron period, so a node with a slightly late clock cannot
  leave a period unclaimed.
- **Keep every node's clock NTP-disciplined.** Listen-along clients probe the unauthenticated
  `/time` endpoint to measure their clock offset, and device presence travels cluster-wide over the
  status exchange — since clients can talk to any node, the measured offset depends on which node
  answers. Nodes with drifting clocks make listen-along sync wobble.
- For the internals of cross-node transcoding, see the
  [architecture documentation](../../architecture/en/04-transcoding.md).

## Where to next

- [Search](06-search-typesense.md) — one Typesense serves the whole cluster
- [Maintenance](07-maintenance-and-troubleshooting.md) — per-node caches and jobs
