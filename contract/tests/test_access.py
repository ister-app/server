"""Who may call what: every operation and every path of access.json, as every kind of caller.

The calls are about things that do not exist, so only the door is tested: whoever may come in gets
an answer about nothing, whoever may not gets refused before that. What people may see of each
other is in the tests of the parts themselves.
"""

import json
import re

from harness import keys, stack
from harness.client import SCHEMA, GraphQlError, User, eventually
from harness.coverage import ACCESS, check

from .support import ADMIN, ANNA, NOBODY, STRANGER, UNKNOWN, Case, scanned

REFUSED = {"UNAUTHORIZED", "FORBIDDEN"}
CALLERS = {"nobody": (NOBODY, {"public"}), "stranger": (STRANGER, {"public"}), "user": (ANNA, {"public", "user"}),
           "admin": (ADMIN, {"public", "user", "admin"})}
# Would throw away what the other tests look at, or start hours of work, if it were let through.
NOT_AS_ADMIN = {"discardDeadLetters", "refreshMetadata", "scanLibraries", "rebuildSearchIndex", "setLibraryVisibleToAll"}


def address(entry):
    return entry["path"].replace("{}", UNKNOWN).replace("{file}", "a")


class Access(Case):
    def test_everything_has_a_level(self):
        self.assertEqual([], check())

    def test_every_operation(self):
        for name, level in ACCESS["graphql"].items():
            for who, (caller, levels) in CALLERS.items():
                if who == "admin" and name in NOT_AS_ADMIN:
                    continue
                with self.subTest(name, who=who):
                    kinds = self.kinds(caller, name)
                    if level in levels:
                        self.assertFalse(kinds & REFUSED, f"{who} should be let in: {kinds}")
                        # An error in a subscription always comes out as an internal one.
                        if name != "deviceCommands":
                            self.assertFalse(kinds & {"INTERNAL_ERROR", "ValidationError"}, kinds)
                    else:
                        self.assertEqual({"UNAUTHORIZED" if who == "nobody" else "FORBIDDEN"}, kinds)

    def kinds(self, caller, name):
        """The kinds of error in the answer; none when there is an answer."""
        call = SCHEMA.call(name)
        try:
            if SCHEMA.operations[name][0] != "subscription":
                caller.graphql(call, note=False)
            else:
                with caller.subscribe(call) as subscription:
                    subscription.next(1)
        except GraphQlError as error:
            # Over a websocket nobody has no way to log in, so that is a plain refusal as well.
            refused_socket = caller is NOBODY and SCHEMA.operations[name][0] == "subscription" and error.kinds & REFUSED
            return {"UNAUTHORIZED"} if refused_socket else error.kinds
        return set()

    def test_every_path(self):
        for entry in ACCESS["rest"]:
            for who, (caller, levels) in CALLERS.items():
                with self.subTest(f"{entry['method']} {entry['path']}", who=who):
                    status = self.call(caller, entry).status
                    if entry["level"] in levels:
                        self.assertNotIn(status, (401, 403))
                        self.assertLess(status, 500)
                    elif who == "stranger" and entry["path"].startswith("/photo/"):
                        self.assertIn(status, (403, 404))  # A photo somebody may not see does not exist.
                    else:
                        self.assertEqual(401 if who == "nobody" else 403, status)

    def call(self, caller, entry, **more):
        kind = entry.get("kind")
        body = entry.get("body", b"{}" if kind == "application/json" else b"x") if entry["method"] == "POST" else None
        return caller.http(entry["method"], address(entry), body, kind=kind, note=False, **more)

    def test_bad_tokens(self):
        key = keys.load_or_create(stack.WORK / "key.json")
        good = keys.token(key, stack.ISSUER, "anna", ["user", "admin"])
        head, claims, signature = good.split(".")
        bad = {
            "rubbish": "rubbish",
            "of another key": keys.token(keys.generate("contract"), stack.ISSUER, "anna", ["user", "admin"]),
            "expired": keys.token(key, stack.ISSUER, "anna", ["user", "admin"], lifetime=-120),
            "of another issuer": keys.token(key, "http://elsewhere/oidc", "anna", ["user", "admin"]),
            "unsigned": f"{keys._b64(json.dumps({'alg': 'none'}).encode())}.{claims}.",
            "cut short": f"{head}.{claims}.{signature[:-8]}",
        }
        for what, token in bad.items():
            with self.subTest(what):
                caller = User(token=token)
                self.assertEqual(401, caller.get("/admin/config").status)
                self.assertEqual(401, caller.post("/graphql", {"query": "{ libraries { id } }"}).status)
                with self.assertRaises((PermissionError, GraphQlError)):
                    with caller.subscribe("subscription { nowPlaying { playQueueId } }") as subscription:
                        subscription.next(2)
        self.assertEqual(200, User(token=good).get("/admin/config").status)

    def test_a_token_in_the_address_opens_only_what_it_is_for(self):
        stream = ANNA.ask("createStreamToken", "token expiresAt")["token"]
        backup = ANNA.post("/photo-upload/token", {"deviceId": "phone"}).json()["token"]
        opens = {"stream": (stream, r"/(hls|images|epub|comic|game|photo)/|/(reading|book)-progress"),
                 "backup": (backup, r"/photo-upload/")}
        for entry in ACCESS["rest"]:
            if entry["level"] == "public":
                continue
            for kind, (token, pattern) in opens.items():
                with self.subTest(f"{entry['method']} {entry['path']}", token=kind):
                    path = address(entry) + ("&" if "?" in entry["path"] else "?") + "token=" + token
                    status = NOBODY.http(entry["method"], path, b"{}" if entry["method"] == "POST" else None,
                                         kind=entry.get("kind"), note=False).status
                    if re.match(pattern, entry["path"]) and entry["path"] != "/photo-upload/token":
                        self.assertNotIn(status, (401, 403))
                    else:
                        self.assertIn(status, (401, 403))
        for token in (stream, backup):
            answer = NOBODY.post(f"/graphql?token={token}", {"query": "{ libraries { id } }"})
            self.assertTrue(answer.status == 401 or answer.json().get("errors"), answer)
        # The epub reader has the browser fetch pictures and styles, which carry the cookie.
        cookie = {"Cookie": f"IsterStreamToken={stream}"}
        self.assertNotIn(NOBODY.get(f"/epub/{UNKNOWN}/resource/a", headers=cookie).status, (401, 403))
        self.assertEqual(401, NOBODY.get("/admin/config", headers=cookie).status)

    def test_a_backup_token_replaces_the_one_before(self):
        first, second = (ANNA.post("/photo-upload/token", {"deviceId": "tablet"}).json()["token"] for _ in range(2))
        self.assertEqual(401, NOBODY.get(f"/photo-upload/config?token={first}").status)
        self.assertEqual(200, NOBODY.get(f"/photo-upload/config?token={second}").status)

    def test_what_anybody_may_know(self):
        name, provider, url = NOBODY.get("/.well-known/ister").text.split("\n")[:3]
        self.assertEqual("contract", name)
        self.assertTrue(provider.startswith(stack.ISSUER), provider)
        self.assertEqual(f"http://node-a:8080{stack.CONTEXT}", url)
        self.assertGreater(NOBODY.get("/time").json()["serverTimeMs"], 1_600_000_000_000)
        self.assertEqual([], NOBODY.ask("getServerInfo", "name url openIdUrl nodes { name }")["nodes"])
        self.assertTrue(eventually(lambda: len(ANNA.ask("getServerInfo", "nodes { name }")["nodes"]) == 2))
        scanned()
        self.assertIn("TMDB", [entry["source"] for entry in NOBODY.ask("attributions", "source name")])

    def test_the_schema_is_the_one_of_the_repository(self):
        """What the server says of itself, against the file the clients are generated from."""
        said = NOBODY.graphql("{ __schema { types { name fields { name } inputFields { name } enumValues { name } } } }",
                              note=False)["__schema"]["types"]
        for entry in said:
            name = entry["name"]
            if name.startswith("__"):
                continue
            for where, field in ((SCHEMA.types, "fields"), (SCHEMA.inputs, "inputFields"), (SCHEMA.enums, "enumValues")):
                if entry[field]:
                    with self.subTest(name):
                        self.assertEqual(sorted(where[name]), sorted(item["name"] for item in entry[field]))
