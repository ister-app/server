#!/usr/bin/env python3
"""Fetches the PostgreSQL programs a standalone server starts, for this computer.

    rust/dev/fetch-postgres.py <directory>

Prints the directory with `postgres`, `initdb` and `pg_ctl`. The archives are those of
github.com/theseus-rs/postgresql-binaries, which are also what the Girens app ships on Windows
and macOS; each is checked against the checksum written down here.
"""

import hashlib
import pathlib
import platform
import sys
import tarfile
import urllib.request

VERSION = "19.0.0"
ARCHIVES = {
    ("Linux", "x86_64"): ("x86_64-unknown-linux-gnu", "ec7044fb9e2f1126383a869e463c8028d403d161c6a4a88501f43ca64112b623"),
    ("Windows", "AMD64"): ("x86_64-pc-windows-msvc", "2cf7918634790e9443ef4edb5ea47006e2fcbaa659e88e74c0dae63cdcf9d19b"),
    ("Darwin", "arm64"): ("aarch64-apple-darwin", "3165a453906bb345f54e189f65db828a76d60e7696191afd26fca6dc73ba51a4"),
    ("Darwin", "x86_64"): ("x86_64-apple-darwin", "f255a9c1a3489b4125794c7d2221ff6d82466d5da24876a3a9655c5a596e2efd"),
}


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__, file=sys.stderr)
        return 2
    here = (platform.system(), platform.machine())
    if here not in ARCHIVES:
        print(f"no PostgreSQL written down for {here}", file=sys.stderr)
        return 1
    target, checksum = ARCHIVES[here]
    name = f"postgresql-{VERSION}-{target}"
    directory = pathlib.Path(sys.argv[1]).resolve()
    programs = directory / name / "bin"
    if not programs.is_dir():
        directory.mkdir(parents=True, exist_ok=True)
        archive = directory / f"{name}.tar.gz"
        url = f"https://github.com/theseus-rs/postgresql-binaries/releases/download/{VERSION}/{name}.tar.gz"
        urllib.request.urlretrieve(url, archive)
        found = hashlib.sha256(archive.read_bytes()).hexdigest()
        if found != checksum:
            print(f"{archive.name} has checksum {found}, not {checksum}", file=sys.stderr)
            return 1
        with tarfile.open(archive) as packed:
            packed.extractall(directory, filter="data")
        archive.unlink()
    print(programs)
    return 0


if __name__ == "__main__":
    sys.exit(main())
