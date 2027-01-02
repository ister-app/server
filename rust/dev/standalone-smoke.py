#!/usr/bin/env python3
"""Starts a built server alone on this computer and walks through its first minutes.

    rust/dev/standalone-smoke.py <ister-server> <directory with postgres, initdb and pg_ctl>

What is checked is what no unit test sees: that the program starts its own PostgreSQL on this
operating system, migrates it, makes the first account, keeps it over a restart and stops when
whoever started it goes away. No FFmpeg is needed; its version check is turned off.
"""

import json
import os
import pathlib
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

START_SECONDS = 180
STOP_SECONDS = 60


def free_port() -> int:
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        return listener.getsockname()[1]


def ask(url, body=None, token=None):
    """The status and the JSON of one request; a refusal is an answer, not an error."""
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(url, data=data, headers=headers)
    try:
        with urllib.request.urlopen(request, timeout=30) as answer:
            text = answer.read().decode()
            return answer.status, json.loads(text) if text else None
    except urllib.error.HTTPError as refusal:
        return refusal.code, None


class Server:
    def __init__(self, program, postgres, data, log):
        self.port = free_port()
        self.base = f"http://127.0.0.1:{self.port}"
        environment = dict(
            os.environ,
            APP_ISTER_MODE="standalone",
            APP_ISTER_STANDALONE_DATADIR=str(data),
            APP_ISTER_STANDALONE_POSTGRESDIR=str(postgres),
            APP_ISTER_STANDALONE_STOPWITHSTDIN="true",
            APP_ISTER_IDP_SETUPSECRET="smoke",
            SERVER_PORT=str(self.port),
            FFMPEG_VERSION_CHECK="false",
        )
        self.log = open(log, "ab")
        self.process = subprocess.Popen(
            [str(program)], env=environment, stdin=subprocess.PIPE, stdout=self.log, stderr=subprocess.STDOUT
        )

    def wait_until_up(self):
        deadline = time.monotonic() + START_SECONDS
        while time.monotonic() < deadline:
            if self.process.poll() is not None:
                raise SystemExit(f"the server ended by itself with {self.process.returncode}")
            try:
                status, answer = ask(f"{self.base}/setup")
                if status == 200:
                    return answer
            except (urllib.error.URLError, ConnectionError, TimeoutError):
                pass
            time.sleep(0.5)
        raise SystemExit(f"the server did not answer within {START_SECONDS} seconds")

    def stop(self):
        """Ends standard input, which is how an app that goes away stops its server."""
        self.process.stdin.close()
        try:
            code = self.process.wait(STOP_SECONDS)
        except subprocess.TimeoutExpired:
            self.process.kill()
            raise SystemExit(f"the server did not stop within {STOP_SECONDS} seconds")
        finally:
            self.log.close()
        if code != 0:
            raise SystemExit(f"the server stopped with {code}")


def expect(what, condition):
    print(("ok    " if condition else "WRONG ") + what, flush=True)
    if not condition:
        raise SystemExit(1)


def walk(program, postgres, data, log):
    server = Server(program, postgres, data, log)
    try:
        expect("a fresh server asks to be set up", server.wait_until_up()["needed"] is True)

        account = {"username": "gerda", "password": "correct horse battery"}
        status, _ = ask(f"{server.base}/setup", dict(account, secret="not it"))
        expect("the wrong secret makes no account", status == 403)
        status, made = ask(f"{server.base}/setup", dict(account, secret="smoke"))
        expect("the right secret makes the administrator", status == 200)
        token = made["tokens"]["access_token"]

        status, settings = ask(f"{server.base}/standalone/settings", token=token)
        expect("the administrator reads the settings", status == 200 and "libraries" in settings)
        status, _ = ask(f"{server.base}/standalone/settings")
        expect("nobody else does", status in (401, 403))

        status, _ = ask(f"{server.base}/computers", {"name": "smoke", "platform": "test"}, token=token)
        expect("a computer can be added to help", status == 200)
    finally:
        if server.process.poll() is None:
            server.stop()
    expect("the server stops when its standard input ends", True)
    expect("PostgreSQL stopped with it", not (data / "postgres" / "data" / "postmaster.pid").exists())

    again = Server(program, postgres, data, log)
    try:
        expect("the account is still there after a restart", again.wait_until_up()["needed"] is False)
    finally:
        if again.process.poll() is None:
            again.stop()


def main() -> int:
    if len(sys.argv) != 3:
        print(__doc__, file=sys.stderr)
        return 2
    program = pathlib.Path(sys.argv[1]).resolve()
    postgres = pathlib.Path(sys.argv[2]).resolve()
    with tempfile.TemporaryDirectory(prefix="ister-smoke-", ignore_cleanup_errors=True) as work:
        data = pathlib.Path(work) / "data"
        log = pathlib.Path(work) / "server.log"
        try:
            walk(program, postgres, data, log)
        except SystemExit as failure:
            if failure.code not in (0, None):
                print(f"failed: {failure.code}", file=sys.stderr)
                for name in (log, data / "postgres" / "postgres.log"):
                    if name.is_file():
                        print(f"--- {name} ---", file=sys.stderr)
                        print(name.read_text(errors="replace")[-6000:], file=sys.stderr)
                return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
