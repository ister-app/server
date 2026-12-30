"""The people of the suite and what several tests look up."""

import functools
import unittest

from harness import stack
from harness.client import GraphQlError, User, eventually

ADMIN = User("root", roles=("user", "admin"))
ANNA = User("anna")
BOB = User("bob")
NOBODY = User()
# Another server of the cluster.
NODE = User("node-c", roles=("node",))
# Logged in at the same provider, but Ister is not for them: a realm is often shared with other things.
STRANGER = User("stranger", roles=None)
UNKNOWN = "00000000-0000-4000-8000-000000000000"


class Case(unittest.TestCase):
    maxDiff = None

    def refused(self, call, *kinds):
        """The call is answered with an error, and one of these kinds when they are given."""
        with self.assertRaises(GraphQlError) as caught:
            call()
        if kinds:
            self.assertTrue(caught.exception.kinds & set(kinds), caught.exception)
        return caught.exception

    def hidden(self, call):
        """What somebody may not see is not there: nothing, an empty list or NOT_FOUND, never FORBIDDEN."""
        try:
            self.assertIn(call(), (None, [], False))
        except GraphQlError as error:
            self.assertEqual({"NOT_FOUND"}, error.kinds, error)


@functools.cache
def scanned():
    """The libraries as the scan left them, by name. Scans once; every test may ask."""
    for user in (ADMIN, ANNA, BOB):
        user.ask("me", "id")
    ADMIN.ask("scanLibraries")
    eventually(settled, timeout=240)
    return {library["name"]: library["id"] for library in ADMIN.ask("libraries", "id name")}


def settled():
    """Nothing in any queue and nobody at work, twice in a row on both nodes."""
    import time
    for _ in range(3):
        for node in stack.DIRECTORIES:
            state = ADMIN.at(node).ask("serverActivitySnapshot", "queueStats { queue depth } nodes { nodeName processing { queue } }")
            busy = [entry["queue"] for entry in state["queueStats"] if entry["depth"] and "dead" not in entry["queue"].lower()]
            busy += [item["queue"] for entry in state["nodes"] for item in entry["processing"] or []]
            if busy or not state["nodes"]:
                return False
        time.sleep(2)
    return True


def content(field, selection, user=ADMIN, **arguments):
    return user.ask(field, "content { " + selection + " }", size=200, **arguments)["content"]


def movie(name):
    scanned()
    return next(film for film in content("movies", "id name mediaFile { id mediaFileStreams { id codecType codecName language } }")
                if film["name"] == name)


def movie_file(name):
    return movie(name)["mediaFile"][0]["id"]


PICTURE = "id type source selected directory { node { name } }"


def download(image, user=ADMIN, more="", **headers):
    """A picture (asked for with PICTURE), from the node that has it: what is fetched is kept by the node that fetched it."""
    return user.at(image["directory"]["node"]["name"]).get(f"/images/{image['id']}/download{more}", headers=headers)


def forget(user, kind, item):
    """Takes what somebody played before out of the history, so that a test can be run again."""
    for before in user.ask("playbackHistory", "id", mediaType=kind, mediaId=item):
        user.ask("deleteWatchStatus", id=before["id"])
