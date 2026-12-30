#!/usr/bin/env python3
"""The contract of the Ister server, tested from the outside. See README.md.

    ./run.py                 bring the servers up, run everything, take them down
    ./run.py build           the image to test, of this checkout
    ./run.py up | down | logs
    ./run.py test [name...]  against servers that are up; without a name everything and the coverage
    ./run.py check           only what needs no server: is every operation in access.json
"""

import argparse
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import time
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from harness import coverage, stack  # noqa: E402

# In this order: what a test needs is there after the ones before it, and the last ones break things.
ORDER = ["access", "scan", "metadata", "libraries", "personal", "playback", "streaming", "reading", "podcasts",
         "games", "photos", "admin", "uploads", "nodes", "faults"]


class Timed(unittest.TextTestResult):
    def startTest(self, test):
        self.began = time.monotonic()
        super().startTest(test)

    def addSuccess(self, test):
        unittest.TestResult.addSuccess(self, test)
        self.stream.writeln(f"ok ({time.monotonic() - self.began:.1f} s)")


def test(names):
    suite = unittest.TestSuite()
    for name in names or ORDER:
        name, _, only = name.partition(".")
        suite.addTests(unittest.defaultTestLoader.loadTestsFromName(f"tests.test_{name}" + (f".{only}" if only else "")))
    good = unittest.TextTestRunner(verbosity=2, resultclass=Timed).run(suite).wasSuccessful()
    if not names:
        problems = coverage.compare()
        good = good and not problems
        print("\n".join(["", *problems, coverage.summary()]))
    return good


def build():
    """The jar of the version in build.gradle: those of earlier versions stay behind next to it."""
    server = stack.ROOT.parent
    subprocess.run(["./gradlew", ":server:bootJar"], cwd=server, check=True)
    version = re.search(r"^\s*version = '([^']+)'", (server / "build.gradle").read_text(), re.M)[1]
    with tempfile.TemporaryDirectory() as context:
        shutil.copy(server / "server" / "build" / "libs" / f"server-{version}.jar", f"{context}/server.jar")
        subprocess.run([stack.ENGINE, "build", "-t", stack.IMAGE, "-f", stack.ROOT / "Dockerfile", context], check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("what", nargs="?", default="all", choices=["all", "build", "up", "down", "logs", "test", "check"])
    parser.add_argument("names", nargs="*")
    chosen = parser.parse_args()
    if chosen.what == "check":
        problems = coverage.check()
        print("\n".join(problems) or "Every operation and path has its place in access.json.")
        sys.exit(bool(problems))
    if chosen.what == "build":
        return build()
    if chosen.what == "test":
        sys.exit(not test(chosen.names))
    if chosen.what in ("up", "down", "logs"):
        return getattr(stack, chosen.what)()
    try:
        stack.up()
        good = test([])
        if not good:
            stack.logs()
    except BaseException:
        stack.logs()
        raise
    finally:
        stack.down()
    sys.exit(not good)


if __name__ == "__main__":
    main()
