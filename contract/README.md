# The contract of the server

What a client, another node and an administrator can count on, tested from the outside. The suite
starts two nodes with everything they need, gives them its own media, and talks to them over HTTP
and the GraphQL websocket only. It knows nothing of Java, Spring or the tables, so a server that is
rewritten, in whatever language, can be held against it.

```bash
contract/run.py build     # the image of this checkout; needs GitHub Packages, see build.gradle
contract/run.py           # up, everything, down
```

Needed: Python 3.12 or newer (nothing from PyPI), podman or docker, and FFmpeg. If yours is older
than 9, use the one of the image: `PATH="$PWD/contract/bin:$PATH" contract/run.py`.

While working on it:

```bash
contract/run.py up                              # and leave it there
contract/run.py test photos games               # as often as needed
contract/run.py test streaming.Streaming.test_name
contract/run.py logs
contract/run.py down
contract/run.py check                           # needs no server: is every operation in access.json
```

## Another server

| Variable | |
|---|---|
| `CONTRACT_IMAGE` | the image to test (`localhost/ister-contract`), for instance `ghcr.io/ister-app/server:main` |
| `CONTRACT_MIGRATIONS_IMAGE` | an image that migrates the database first, for a server that does not do so itself (the native image) |
| `CONTRACT_ENGINE` | `podman` or `docker`; by itself whichever is there |
| `CONTRACT_WORK` | where the media are made (`contract/work`) |

A new server has to understand the environment variables in `harness/stack.py` (`server_env`): they
are what the chart and docker-compose set. It may store and queue as it likes. The images of
PostgreSQL, RabbitMQ and Typesense are only there because the present one asks for them; the fault
tests that restart the database and the broker are the one place that names them.

## What is in it

| Test | |
|---|---|
| `access` | who may call what: every operation and path against no token, a token without a role, a user, an administrator and a node |
| `scan` | what the server makes of a tree of files, against `golden/scan.json` |
| `metadata`, `libraries`, `personal` | what comes from outside, who sees which library, what belongs to one user |
| `playback`, `streaming` | queues, remote control and sharing; playlists and segments, judged by their packets |
| `reading`, `podcasts`, `games`, `photos` | the other kinds of media |
| `admin`, `uploads` | diagnosis and repair, uploading in pieces |
| `nodes`, `faults` | two nodes as one; crashes, restarts, and services that are down, busy or slow |

Two files are to be kept up, and a change to the API without them fails:

- **`access.json`** holds the level of every operation and path (`public`, `user`, `admin`, `node`).
  `run.py check` compares it with the schema and the controllers.
- **`uncovered.json`** holds what no test calls with success, each with the reason. A full run fails
  on something new that is not tested, and on something in the list that is by now.

`CONTRACT_WRITE_GOLDEN=1 contract/run.py test scan` writes `golden/scan.json` anew. Read the
difference: it is what everybody's library will look like after the next scan. After a change in
`harness/media.py`, remove `contract/work` first.

The outside world is `harness/stub.py`: sign-in, TMDB, MusicBrainz, Open Library, Wikipedia, iTunes
and a podcast feed. `POST /rule` makes it slow or broken for a path, `GET /requests` tells what the
server asked.

## Known, and left as it is

The tests hold these for how it works now, or step around them; none is meant to be kept.

- A server killed between storing a file and queueing its analysis leaves a file without streams, and
  a scan does not repair it. `consistencyReport` finds it and `republishEvent` sets it right.
- `GAME_FOUND` goes to whichever node is free. For a PS3 game a node without the files cannot read
  `PARAM.SFO`, and title, id and icon stay empty. The golden file leaves them out.
- An album folder `Artist - Album (2015) [FLAC]` becomes an album named "Album (2015)" without a year.
- Malformed input (an id that is no UUID, a month that is no month) is an `INTERNAL_ERROR`.
- `scanLibraries` with an unknown library and `setRating` on an item in a closed library say `true`.
