---
description: Run the Ister media server alone on one computer, without PostgreSQL, RabbitMQ or an OIDC provider to install — the mode the Girens desktop app starts for you.
---

# Standalone: one computer, nothing beside it

A cluster needs PostgreSQL, RabbitMQ and an OIDC provider next to the server
([Installation](02-installation.md)). Somebody who only wants their own films on their own
computer needs none of that. In **standalone mode** the server brings it all itself:

| A cluster has | Standalone has instead |
| --- | --- |
| PostgreSQL, deployed and migrated by you | Its own PostgreSQL, started and stopped with the server, migrated at every start |
| RabbitMQ | Queues inside the server process |
| An OIDC provider | Its own sign-in, with accounts and passwords in its database |
| Configuration files and environment variables | Settings chosen in the app |

The [Girens](https://ister.app/girens) desktop app (Linux, macOS, Windows) ships the server and starts
it this way when you choose "I have no server" at sign-in. This chapter describes what happens
underneath, for whoever wants to run it by hand or find out why it does not start.

Standalone mode is part of the server written in Rust (`rust/`); the Java server does not have it.

## Starting it

```shell
APP_ISTER_MODE=standalone ister-server
```

| Variable | Meaning | Default |
| --- | --- | --- |
| `APP_ISTER_MODE` | `standalone`, or `cluster` for a node of a cluster | `cluster` |
| `APP_ISTER_STANDALONE_DATADIR` | Where everything is kept | `~/.local/share/ister-server` (Linux), `~/Library/Application Support/Ister/server` (macOS), `%LOCALAPPDATA%\Ister\server` (Windows) |
| `APP_ISTER_STANDALONE_POSTGRESDIR` | The directory with `postgres`, `initdb` and `pg_ctl` | `postgres/bin` next to the server, else the `PATH` |
| `APP_ISTER_STANDALONE_STOPWITHSTDIN` | Stop when standard input ends, so the server never outlives the app that started it | `false` |
| `SERVER_ADDRESS` | The address to listen on | `127.0.0.1` in standalone mode, every address in a cluster |
| `SERVER_PORT` | The port of the API | `8080` |
| `APP_ISTER_IDP_SETUPSECRET` | A secret the first account can only be made with | none |

PostgreSQL 19 and FFmpeg 9 must be there as programs; the app ships both. Everything else in
[Configuration](03-configuration.md) applies as it does to a cluster, and whatever you set in
the environment wins over what standalone mode would choose.

### The data directory

| Path | What |
| --- | --- |
| `postgres/data/` | The database |
| `postgres/password` | Its password, made once; only the server needs it |
| `postgres/postgres.log` | The log of PostgreSQL |
| `idp/signing-key` | The key logins are signed with |
| `settings.json` | What was chosen in the app |
| `queues.json` | Work that was waiting when the server stopped; read and removed at the next start |
| `cache/`, `tmp/` | The cache and transcode directories |

Back up the whole directory while the server is stopped. Losing `idp/signing-key` signs
everybody out; losing `postgres/` loses the library, the watch history and the accounts.

## Setting it up

A fresh server has no account. `GET /setup` says so (`{"needed": true}`), and one request makes
the administrator and signs them in:

```shell
curl -X POST http://127.0.0.1:8080/setup -H 'Content-Type: application/json' \
  -d '{"username": "gerda", "password": "correct horse battery"}'
```

This works **once**, and only **from the computer the server runs on** — not through a reverse
proxy. With `APP_ISTER_IDP_SETUPSECRET` set, the request must carry it as `"secret"` as well;
the app sets one, so nothing else on the computer can get in first.

## Settings

An administrator reads and writes the settings at `/standalone/settings`:

```json
{
  "name": "Home",
  "onNetwork": true,
  "address": "http://192.168.1.5:8080",
  "tmdbApiKey": "…",
  "libraries": [
    {"name": "Films", "type": "MOVIE", "folders": ["/home/gerda/Videos/Films"]},
    {"name": "Podcasts", "type": "PODCAST", "folders": []}
  ]
}
```

- `onNetwork` lets other devices in the house reach the server; `address` is where they reach
  it. Without it the server listens on this computer only.
- `tmdbApiKey` is the API read access token of themoviedb.org. Without it there are no posters
  and descriptions.
- A library's `type` is one of `MOVIE`, `SHOW`, `MUSIC`, `BOOK`, `PODCAST`, `COMIC`, `GAME`,
  `PHOTO` ([Libraries](04-libraries-and-media-layout.md)). Every kind but `PODCAST` needs at
  least one folder, and a folder is in one library only.

Settings that cannot work are refused with the reason. Accepted settings are kept, and the
server starts anew with them inside the same process, which takes a few seconds; the database
keeps running. Taking a folder out of a library stops it being scanned; what was found in it
stays in the database.

Every start looks through the folders of all libraries, so what was added while the server was
off shows up, and so does a folder that was just chosen.

## Accounts

The server's own sign-in speaks OpenID Connect under `/idp/`, so every player signs in the way
it does with a provider: in the browser, or with a code on a television
([Users](09-users-sharing-and-access.md)). An administrator manages accounts:

| Request | Does |
| --- | --- |
| `GET /local-accounts` | Lists the accounts |
| `POST /local-accounts` | Makes one: `{"username", "password", "name", "email", "admin"}` |
| `POST /local-accounts/{id}/password` | Sets a password: `{"password"}` |
| `POST /local-accounts/{id}/delete` | Removes an account; the last administrator stays |
| `POST /local-accounts/me/password` | Anybody changes their own: `{"currentPassword", "password"}` |

A password has at least 8 characters. A new password signs every device of that account out.
After five wrong passwords in a row a name waits half a minute.

The sign-in can also be used without standalone mode, by a small cluster that wants no
provider: set `APP_ISTER_IDP_ENABLED=true` and `APP_ISTER_IDP_KEYFILE` to a file on a
persistent volume, on every node the same. A login ends at an address on the player's own
computer, at the server's own address, or at one listed in `app.ister.idp.redirect-uris`.

## What standalone mode does not do

- **No second node.** The queues are inside the process, so there is nothing for another node
  to connect to. A computer that should help a cluster joins that cluster instead
  ([Multi-node](05-multi-node.md)).
- **No work survives a crash.** Work that was waiting is kept when the server stops properly.
  After a crash or a power cut it is gone; a library scan finds what was missed.
