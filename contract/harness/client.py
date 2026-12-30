"""How the tests talk to a server: HTTP, GraphQL, and GraphQL over a websocket. Standard library
only. Everything that is answered well is written down, for the coverage (harness/coverage.py)."""

import base64
import json
import os
import re
import socket
import struct
import time
import urllib.error
import urllib.parse
import urllib.request

from . import keys, stack

covered_operations, covered_paths = set(), set()


class Answer:
    def __init__(self, status, headers, body):
        self.status, self.headers, self.body = status, headers, body

    @property
    def text(self):
        return self.body.decode("utf-8", "replace")

    def json(self):
        return json.loads(self.body)

    def __repr__(self):
        return f"{self.status} {self.text[:300]!r}"


class GraphQlError(AssertionError):
    def __init__(self, errors):
        super().__init__(json.dumps(errors)[:800])
        self.errors = errors
        self.kinds = {(error.get("extensions") or {}).get("classification") for error in errors}


class User:
    """Somebody at a server: a name with roles, or a bare token, or nobody at all."""

    def __init__(self, name=None, roles=("user",), node="node-a", token=None, **claims):
        self.name, self.node = name, node
        if token is None and name is not None:
            key = keys.load_or_create(stack.WORK / "key.json")
            token = keys.token(key, claims.pop("issuer", stack.ISSUER), name,
                               list(roles) if roles is not None else None, **claims)
        self.token = token

    def at(self, node):
        return User(self.name, node=node, token=self.token)

    def http(self, method, path, body=None, headers=None, kind=None, timeout=90, note=True):
        url = path if path.startswith("http") else stack.URL[self.node] + path
        headers = dict(headers or {})
        if isinstance(body, (dict, list)):
            body, kind = json.dumps(body).encode(), kind or "application/json"
        if body is not None:
            headers.setdefault("Content-Type", kind or "application/octet-stream")
        if self.token:
            headers.setdefault("Authorization", f"Bearer {self.token}")
        request = urllib.request.Request(url, body, headers, method=method)
        try:
            with urllib.request.urlopen(request, timeout=timeout) as answer:
                result = Answer(answer.status, answer.headers, answer.read())
        except urllib.error.HTTPError as error:
            result = Answer(error.code, error.headers, error.read())
        if note and result.status < 400:
            covered_paths.add((method, urllib.parse.urlsplit(url).path.removeprefix(stack.CONTEXT)))
        return result

    def get(self, path, **more):
        return self.http("GET", path, **more)

    def post(self, path, body=b"", **more):
        return self.http("POST", path, body, **more)

    def graphql(self, query, note=True, **variables):
        """The data of a call; a GraphQlError when there is an error in the answer."""
        answer = self.http("POST", "/graphql", {"query": query, "variables": variables}, note=False)
        if answer.status != 200:
            raise GraphQlError([{"message": str(answer), "extensions": {"classification": f"HTTP {answer.status}"}}])
        result = answer.json()
        if result.get("errors"):
            raise GraphQlError(result["errors"])
        if note:
            covered_operations.update(field for field, value in result["data"].items() if value is not None)
        return result["data"]

    def ask(self, field, selection="", **arguments):
        """One operation by name. The types of the arguments come from the schema."""
        kind, known, _ = SCHEMA.operations[field]
        declared = ", ".join(f"${name}: {known[name][0]}" for name in arguments)
        passed = ", ".join(f"{name}: ${name}" for name in arguments)
        head = f"{kind}({declared})" if arguments else kind
        call = f"{field}({passed})" if arguments else field
        return self.graphql(f"{head} {{ {call} {'{ ' + selection + ' }' if selection else ''} }}", **arguments)[field]

    def subscribe(self, query, **variables):
        return Subscription(self, query, variables)


class Subscription:
    """graphql-transport-ws on the socket itself; use it in a `with`."""

    def __init__(self, user, query, variables=None, connect_token=True):
        url = urllib.parse.urlsplit(stack.URL[user.node])
        self.user, self.query, self.variables, self.connect_token = user, query, variables or {}, connect_token
        self.socket = socket.create_connection((url.hostname, url.port), timeout=30)
        nonce = base64.b64encode(os.urandom(16)).decode()
        self.socket.sendall((f"GET {url.path}/graphql HTTP/1.1\r\nHost: {url.netloc}\r\nUpgrade: websocket\r\n"
                             f"Connection: Upgrade\r\nSec-WebSocket-Key: {nonce}\r\nSec-WebSocket-Version: 13\r\n"
                             "Sec-WebSocket-Protocol: graphql-transport-ws\r\n\r\n").encode())
        self.buffer = b""
        while b"\r\n\r\n" not in self.buffer:
            self.buffer += self._read()
        head, self.buffer = self.buffer.split(b"\r\n\r\n", 1)
        if b" 101 " not in head.split(b"\r\n")[0] + b" ":
            raise ConnectionError(head.decode())

    def __enter__(self):
        payload = {"Authorization": f"Bearer {self.user.token}"} if self.user.token and self.connect_token else {}
        self._send({"type": "connection_init", "payload": payload})
        acknowledged = self._receive(30)
        if acknowledged is None or acknowledged["type"] != "connection_ack":
            raise PermissionError(f"not acknowledged: {acknowledged}")
        self._send({"type": "subscribe", "id": "1", "payload": {"query": self.query, "variables": self.variables}})
        return self

    def __exit__(self, *_):
        self.socket.close()

    def next(self, timeout=30):
        """The next event, or a GraphQlError; None when nothing came in time."""
        message = self._receive(timeout)
        if message is None:
            return None
        if message["type"] == "error":
            raise GraphQlError(message["payload"])
        if message["type"] == "complete":
            raise StopIteration
        if message["payload"].get("errors"):
            raise GraphQlError(message["payload"]["errors"])
        covered_operations.update(message["payload"]["data"])
        return message["payload"]["data"]

    def until(self, wanted, timeout=60):
        """The first event for which `wanted` is true."""
        end, seen = time.monotonic() + timeout, []
        while time.monotonic() < end:
            event = self.next(max(0.1, end - time.monotonic()))
            if event is not None and wanted(event):
                return event
            seen.append(event)
        raise AssertionError(f"no such event in {timeout} s; the last were {str(seen[-3:])[:900]}")

    def _read(self):
        data = self.socket.recv(65536)
        if not data:
            raise ConnectionError("closed by the server")
        return data

    def _take(self, count):
        while len(self.buffer) < count:
            self.buffer += self._read()
        taken, self.buffer = self.buffer[:count], self.buffer[count:]
        return taken

    def _frame(self, code, data):
        mask = os.urandom(4)
        size = len(data)
        head = bytes([0x80 | code]) + (bytes([0x80 | size]) if size < 126 else bytes([0xFE]) + struct.pack(">H", size))
        self.socket.sendall(head + mask + bytes(byte ^ mask[at % 4] for at, byte in enumerate(data)))

    def _send(self, message):
        self._frame(1, json.dumps(message).encode())

    def _receive(self, timeout):
        end, parts = time.monotonic() + timeout, b""
        while True:
            left = end - time.monotonic()
            if left <= 0:
                return None
            self.socket.settimeout(left)
            try:
                # Not taken off the buffer before the whole frame is there: a timeout loses nothing.
                while (whole := self._whole()) is None:
                    self.buffer += self._read()
            except TimeoutError:
                return None
            except ConnectionError:
                return {"type": "closed"}
            first, data = whole
            code = first & 15
            if code == 8:
                return {"type": "closed", "code": struct.unpack(">H", data[:2])[0] if data else None}
            if code == 9:
                self._frame(10, data)
                continue
            if code == 10:
                continue
            parts += data
            if not first & 0x80:
                continue
            message, parts = json.loads(parts), b""
            if message["type"] == "ping":
                self._send({"type": "pong"})
            elif message["type"] != "pong":
                return message

    def _whole(self):
        buffer = self.buffer
        if len(buffer) < 2:
            return None
        size, at = buffer[1] & 127, 2
        if size >= 126:
            width = 2 if size == 126 else 8
            if len(buffer) < 2 + width:
                return None
            size, at = int.from_bytes(buffer[2:2 + width], "big"), 2 + width
        if len(buffer) < at + size:
            return None
        self._take(at)
        return buffer[0], self._take(size)


def stub(path, body=None):
    request = urllib.request.Request(stack.URL["stub"] + "/control" + path,
                                     json.dumps(body).encode() if body is not None else None,
                                     method="GET" if body is None else "POST")
    with urllib.request.urlopen(request, timeout=30) as answer:
        return json.loads(answer.read())


def eventually(check, timeout=120, every=1.0):
    """Runs `check` until it neither fails nor returns something false, and gives what it returned."""
    end = time.monotonic() + timeout
    while True:
        try:
            result = check()
            if result:
                return result
            problem = AssertionError(f"still {result!r} after {timeout} s")
        except (AssertionError, OSError, LookupError, TypeError) as error:
            problem = error
        if time.monotonic() > end:
            raise problem
        time.sleep(every)


def normal(path):
    """/hls/<uuid>/master.m3u8 as /hls/{}/master.m3u8."""
    return re.sub(r"[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}", "{}", path)


from .schema import Schema  # noqa: E402

SCHEMA = Schema()
