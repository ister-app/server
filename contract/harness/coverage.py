"""What there is, against what the suite knows of and has seen answered.

`check` needs no server: every operation of the schema and every path of the controllers has a
level in access.json, and nothing is in there that no longer exists. `compare` runs after the
whole suite: an operation nobody called with success has to be in uncovered.json, and that list
only gets shorter.
"""

import json
import pathlib
import re

from . import client, schema

ROOT = pathlib.Path(__file__).resolve().parent.parent
ACCESS = json.loads((ROOT / "access.json").read_text())
MAPPING = re.compile(r'@(Get|Post|Put|Delete|Patch)Mapping(?:\(\s*(?:value\s*=\s*)?((?:"[^"]*"|[\w.]+|\s*\+\s*)+)?[^)]*\))?')


def controllers():
    """The paths in the Java sources; empty when the server is no longer written in Java."""
    found = {}
    for file in ROOT.parent.glob("*/src/main/java/**/*Controller.java"):
        text = file.read_text()
        prefix = re.search(r'@RequestMapping\("([^"]+)"\)\s*(?:@[^\n]+\n)*public class', text)
        for verb, path in MAPPING.findall(text):
            literal = "".join(part if part.startswith('"') else "{constant}" for part in re.findall(r'"[^"]*"|[\w.]+', path or ""))
            full = (prefix.group(1) if prefix else "") + literal.replace('"', "").replace("\\\\", "\\")
            found[(verb.upper(), full)] = file.name
    return found


def _matcher(path):
    """A mapping as a regular expression over the paths of access.json."""
    pattern = ""
    for literal, variable in re.findall(r"([^{}]+)|\{((?:[^{}]|\{[^{}]*\})*)\}", path):
        name, _, rule = variable.partition(":")
        pattern += re.escape(literal) if literal else ".+" if name.startswith("*") or name == "constant" else (rule or "[^/]+")
    return re.compile(pattern)


def known_paths():
    return [(entry["method"], entry["path"].split("?")[0]) for entry in ACCESS["rest"]]


def check():
    problems = []
    operations = schema.Schema().operations
    problems += [f"{name}: in the schema, without a level in access.json" for name in sorted(set(operations) - set(ACCESS["graphql"]))]
    problems += [f"{name}: in access.json, not in the schema" for name in sorted(set(ACCESS["graphql"]) - set(operations))]
    for name, documentation in schema.descriptions().items():
        level = ACCESS["graphql"].get(name)
        if level and (level == "admin") != ("Admin only" in documentation):
            problems.append(f"{name}: its description in the schema and access.json ({level}) disagree on who may call it")
    # HEAD is answered by what answers GET.
    listed, java = [("GET" if method == "HEAD" else method, path) for method, path in known_paths()], controllers()
    matchers = {key: _matcher(key[1]) for key in java}
    sample = {key: key[1].replace("{}", "0-0").replace("{file}", "a") for key in listed}
    for (verb, path), file in sorted(java.items()):
        if not any(verb == other[0] and matchers[verb, path].fullmatch(sample[other]) for other in listed):
            problems.append(f"{verb} {path} ({file}): without a level in access.json")
    if java:
        for key in listed:
            if not any(key[0] == verb and matchers[verb, path].fullmatch(sample[key]) for verb, path in java):
                problems.append(f"{key[0]} {key[1]}: in access.json, but no controller has it")
    return problems


def _seen():
    operations = {name for name in client.covered_operations if name in ACCESS["graphql"]}
    paths = set()
    for method, path in known_paths():
        pattern = re.escape(path).replace(r"\{\}", "[0-9a-f-]{36}").replace(r"\{file\}", ".*").replace("/STEAM/x/", "/[^/]+/[^/]+/")
        pattern = re.sub(r"(?<=/)[01](?=/|$)", r"\\d+", pattern)
        if any(verb == method and re.fullmatch(pattern, seen) for verb, seen in client.covered_paths):
            paths.add(f"{method} {path}")
    return operations | paths


def _all():
    return set(ACCESS["graphql"]) | {f"{method} {path}" for method, path in known_paths()}


def compare():
    excused = json.loads((ROOT / "uncovered.json").read_text())
    seen = _seen()
    return [f"{name}: no test has called it with success" for name in sorted(_all() - seen - set(excused))] + \
           [f"{name}: is covered now, take it out of uncovered.json" for name in sorted(set(excused) & seen)] + \
           [f"{name}: in uncovered.json, but it does not exist" for name in sorted(set(excused) - _all())]


def summary():
    seen, everything = _seen(), _all()
    return f"Called with success: {len(seen & everything)} of {len(everything)} operations and paths."
