"""The containers the suite runs against: two server nodes with their database, broker and search
engine, and the stub for the outside world. Uses podman or docker, whichever is there.

What a server is given is what docker-compose and the Helm chart give it: the names of the
environment variables are part of the contract. Nothing below or in the tests looks inside it.
"""

import json
import os
import pathlib
import shutil
import subprocess
import sys
import time
import urllib.error
import urllib.request

from . import keys, media

ROOT = pathlib.Path(__file__).resolve().parent.parent
WORK = pathlib.Path(os.environ.get("CONTRACT_WORK", ROOT / "work"))
IMAGE = os.environ.get("CONTRACT_IMAGE", "localhost/ister-contract")
# For a server that does not migrate its own database (what the chart does with an init container).
MIGRATIONS = os.environ.get("CONTRACT_MIGRATIONS_IMAGE", "")
PREFIX = "ister-contract"
# The API lives under a path, as it does behind the chart: it is easily forgotten.
CONTEXT = "/api"
PORTS = {"node-a": 28080, "node-b": 28081, "stub": 28090}
URL = {name: f"http://localhost:{port}" + (CONTEXT if name != "stub" else "") for name, port in PORTS.items()}
ISSUER = "http://stub:8000/oidc"

LIBRARIES = {"movies": "MOVIE", "secret": "MOVIE", "shows": "SHOW", "music": "MUSIC", "books": "BOOK",
             "comics": "COMIC", "games": "GAME", "photos": "PHOTO", "podcasts": "PODCAST"}
# node-b holds one directory of its own, in the library the films of node-a are in.
DIRECTORIES = {"node-a": {name: name for name in LIBRARIES if name != "podcasts"}, "node-b": {"remote": "movies"}}

ENGINE = os.environ.get("CONTRACT_ENGINE") or shutil.which("podman") or shutil.which("docker")


def engine(*args, check=True, quiet=False):
    done = subprocess.run([ENGINE, *map(str, args)], text=True, capture_output=True)
    if check and done.returncode:
        raise RuntimeError(f"{ENGINE} {' '.join(map(str, args))}\n{done.stderr}")
    return done.stdout if not quiet else ""


def name(part):
    return f"{PREFIX}-{part}"


def run(part, image, *command, env=None, publish=None, volumes=(), options=()):
    arguments = ["run", "-d", "--name", name(part), "--network", PREFIX, "--network-alias", part]
    for key, value in (env or {}).items():
        arguments += ["-e", f"{key}={value}"]
    for volume in volumes:
        arguments += ["-v", volume]
    if publish:
        arguments += ["-p", f"127.0.0.1:{PORTS[part]}:{publish}"]
    engine(*arguments, *options, image, *command)


def wait(what, ready, timeout=240):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if ready():
            return
        time.sleep(1)
    raise TimeoutError(f"{what} is not there after {timeout} s")


def answers(url):
    try:
        with urllib.request.urlopen(url, timeout=5) as answer:
            return answer.status == 200
    except (urllib.error.URLError, OSError):
        return False


def server_env(node):
    env = {
        "DB_HOST": "database", "SPRING_RABBITMQ_HOST": "broker", "OIDC_URL": ISSUER,
        "SERVER_SERVLET_CONTEXT_PATH": CONTEXT, "APP_ISTER_CLUSTER_NAME": "contract", "APP_ISTER_SERVER_NAME": node,
        "APP_ISTER_SERVER_URL": f"http://{node}:8080{CONTEXT}", "ISTER_LANGUAGES": "en,nl",
        "TYPESENSE_ENABLED": "true", "TYPESENSE_HOST": "search", "TYPESENSE_API_KEY": "contract",
        "UPLOAD_MIN_FREE_SPACE": "0", "UPLOAD_CHUNK_SIZE": "64KB", "PHOTOS_UPLOAD_CHUNK_SIZE": "64KB",
        "PHOTOS_UPLOAD_DIRECTORY": "photos",
        "APP_ISTER_SERVER_TMDB_APIKEY": "contract", "SPRING_CLOUD_OPENFEIGN_CLIENT_CONFIG_TMDB_URL": "http://stub:8000/tmdb",
        "APP_ISTER_WORKER_TMDB_IMAGE_BASE": "http://stub:8000/img", "APP_ISTER_WORKER_MUSICBRAINZ_BASE": "http://stub:8000/musicbrainz",
        "APP_ISTER_WORKER_MUSICBRAINZ_COVERART_RELEASE_BASE": "http://stub:8000/coverart/release",
        "APP_ISTER_WORKER_MUSICBRAINZ_COVERART_RELEASE_GROUP_BASE": "http://stub:8000/coverart/release-group",
        "APP_ISTER_WORKER_MUSICBRAINZ_COMMONS_FILEPATH_BASE": "http://stub:8000/img/",
        "APP_ISTER_WORKER_OPENLIBRARY_BASE": "http://stub:8000/openlibrary",
        "APP_ISTER_WORKER_OPENLIBRARY_COVERS_BASE": "http://stub:8000/img/",
        "APP_ISTER_WORKER_OPENLIBRARY_AUTHOR_PHOTO_BASE": "http://stub:8000/img/",
        "APP_ISTER_WORKER_WIKIDATA_ENTITY_BASE": "http://stub:8000/wikidata/entity/",
        "APP_ISTER_WORKER_WIKIDATA_API_BASE": "http://stub:8000/wikidata/api",
        "APP_ISTER_WORKER_WIKIPEDIA_SUMMARY_TEMPLATE": "http://stub:8000/wikipedia/{lang}/summary/{title}",
        "APP_ISTER_API_PODCAST_ITUNES_BASE": "http://stub:8000/itunes",
        "APP_ISTER_WORKER_LUDUSAVI_MANIFEST_URL": "http://stub:8000/ludusavi/manifest.yaml",
        "APP_ISTER_WORKER_STEAM_ARTWORK_CDN_BASE": "http://stub:8000/steam",
        "UNFINISHED_ANALYSIS_AGE": "15s",
        "APP_ISTER_WORKER_PODCAST_AUTO_DOWNLOAD_COUNT": "2",
    }
    for index, (library, kind) in enumerate(LIBRARIES.items()):
        env[f"APP_ISTER_DISK_LIBRARIES_{index}_NAME"] = library
        env[f"APP_ISTER_DISK_LIBRARIES_{index}_TYPE"] = kind
    for index, (directory, library) in enumerate(DIRECTORIES[node].items()):
        env[f"APP_ISTER_DISK_DIRECTORIES_{index}_NAME"] = directory
        env[f"APP_ISTER_DISK_DIRECTORIES_{index}_PATH"] = f"/media/{directory}"
        env[f"APP_ISTER_DISK_DIRECTORIES_{index}_LIBRARY"] = library
    return env


def start_node(node):
    run(node, IMAGE, env=server_env(node), publish=8080,
        # Only what the node has of its own: node-a cannot reach the films of node-b but through it.
        volumes=[f"{name('media-' + node)}:/media", f"{name('cache-' + node)}:/cache"])


def await_node(node):
    wait(node, lambda: answers(f"{URL[node]}/.well-known/ister"))


def up():
    down()
    if not (WORK / "feed" / "made.json").exists():
        print("==> Making the media", flush=True)
        shutil.rmtree(WORK, ignore_errors=True)
        media.make(WORK / "media", WORK / "feed")
    keys.load_or_create(WORK / "key.json")
    print("==> Starting the containers", flush=True)
    engine("network", "create", PREFIX)
    helper = "docker.io/library/python:3.13-alpine"
    for node, directories in DIRECTORIES.items():
        # A volume rather than a bind mount: the server runs as user 1000 and writes into its libraries.
        copies = " && ".join(f"cp -r /src/{directory} /media/" for directory in directories)
        engine("run", "--rm", "--user", "0", "-v", f"{WORK / 'media'}:/src:ro,z", "-v", f"{name('media-' + node)}:/media",
               helper, "sh", "-c", f"{copies} && chown -R 1000:1000 /media")
    run("stub", helper, "python", "/contract/harness/stub.py", publish=8000,
        volumes=[f"{ROOT / 'harness'}:/contract/harness:ro,z", f"{WORK / 'key.json'}:/work/key.json:ro,z",
                 f"{WORK / 'feed'}:/work/feed:ro,z"])
    run("database", "docker.io/library/postgres:19-alpine",
        env={"POSTGRES_USER": "ister", "POSTGRES_PASSWORD": "ister", "POSTGRES_DB": "ister"})
    run("broker", "docker.io/library/rabbitmq:4-alpine",
        env={"RABBITMQ_DEFAULT_USER": "user", "RABBITMQ_DEFAULT_PASS": "password"})
    run("search", "docker.io/typesense/typesense:30.2", "--data-dir", "/tmp", "--api-key", "contract")
    wait("the stub", lambda: answers(f"{URL['stub']}/oidc/jwks"))
    # Over TCP: the socket already answers while the image still initialises its database.
    wait("the database", lambda: "accepting" in engine("exec", name("database"), "pg_isready", "-h", "127.0.0.1",
                                                       "-U", "ister", check=False))
    wait("the broker", lambda: "Ping succeeded" in engine("exec", name("broker"), "rabbitmq-diagnostics", "ping", check=False))
    if MIGRATIONS:
        engine("run", "--rm", "--network", PREFIX, "-e", "FLYWAY_URL=jdbc:postgresql://database:5432/ister",
               "-e", "FLYWAY_USER=ister", "-e", "FLYWAY_PASSWORD=ister", MIGRATIONS)
    # One after the other: they share a database, and the first one creates what is in it.
    for node in DIRECTORIES:
        start_node(node)
        await_node(node)
    print("==> Up: " + json.dumps(URL), flush=True)


def down():
    for part in ("node-a", "node-b", "stub", "database", "broker", "search"):
        engine("rm", "-f", "-v", name(part), check=False)
    for volume in ("media-node-a", "media-node-b", "cache-node-a", "cache-node-b"):
        engine("volume", "rm", "-f", name(volume), check=False)
    engine("network", "rm", PREFIX, check=False)


def logs(target=sys.stdout):
    for part in ("node-a", "node-b", "stub", "database", "broker", "search"):
        done = subprocess.run([ENGINE, "logs", "--tail", "400", name(part)], text=True, stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT)
        print(f"===== {part}\n{done.stdout}", file=target)


def restart(part, how="restart"):
    """`kill` and start again is a crash; `restart` lets the process finish what it wants to."""
    if how == "kill":
        engine("kill", name(part))
        engine("start", name(part))
    else:
        engine(how, name(part))


def in_media(node, *command):
    """A command among the media of a node, as if its owner did it there."""
    return engine("exec", name(node), *command)
