"""Reads the GraphQL schema of the repository: what the suite has to cover, and enough of the
types to write a valid call of every operation."""

import pathlib
import re

FILE = pathlib.Path(__file__).resolve().parents[2] / "api/src/main/resources/graphql/schema.graphqls"
KINDS = {"Query": "query", "Mutation": "mutation", "Subscription": "subscription"}
SCALARS = {"ID": "00000000-0000-4000-8000-000000000000", "String": "2020-01", "Int": 1, "Float": 1.0, "Boolean": True}
TOKEN = re.compile(r'"""(?:.|\n)*?"""|"(?:\\.|[^"\\\n])*"|#[^\n]*|[\s,]+|(\.\.\.|[A-Za-z_]\w*|-?\d+(?:\.\d+)?|[{}()\[\]:!=|&@])')


class Schema:
    def __init__(self, source=None):
        text = source if source is not None else FILE.read_text()
        self.tokens = [match.group(1) for match in TOKEN.finditer(text) if match.group(1)]
        self.enums, self.inputs, self.types, self.unions = {}, {}, {}, {}
        at = 0
        while at < len(self.tokens):
            at = self._definition(at)
        self.operations = {field: (KINDS[kind], *spec) for kind in KINDS for field, spec in self.types.get(kind, {}).items()}

    def _definition(self, at):
        word = self.tokens[at]
        if word == "extend":
            return self._definition(at + 1)
        if word == "scalar":
            return at + 2
        name = self.tokens[at + 1]
        if word == "union":
            members, at = [self.tokens[at + 3]], at + 4
            while at < len(self.tokens) and self.tokens[at] == "|":
                members, at = members + [self.tokens[at + 1]], at + 2
            self.unions[name] = members
            return at
        if word not in ("type", "input", "enum", "interface"):
            raise ValueError(f"cannot read {word} {name}")
        while self.tokens[at] != "{":
            at += 1
        at += 1
        found = {} if word != "enum" else []
        while self.tokens[at] != "}":
            field = self.tokens[at]
            at += 1
            if word == "enum":
                found.append(field)
                continue
            arguments = {}
            if self.tokens[at] == "(":
                at += 1
                while self.tokens[at] != ")":
                    argument = self.tokens[at]
                    kind, default, at = self._type(at + 2)
                    arguments[argument] = (kind, default)
                at += 1
            kind, default, at = self._type(at + 1)
            found[field] = (kind, default) if word == "input" else (arguments, kind)
        {"enum": self.enums, "input": self.inputs}.get(word, self.types).setdefault(name, found)
        return at + 1

    def _type(self, at):
        start = at
        while self.tokens[at] in ("[", "]", "!") or at == start or self.tokens[at - 1] == "[":
            at += 1
        kind, default = "".join(self.tokens[start:at]), False
        if self.tokens[at] == "=":
            default, at = True, at + 2
        return kind, default, at

    def value(self, kind):
        """The smallest literal of a type."""
        kind = kind.rstrip("!")
        if kind.startswith("["):
            return "[]"
        if kind in self.enums:
            return self.enums[kind][0]
        if kind in self.inputs:
            return "{" + ", ".join(f"{field}: {self.value(of)}" for field, (of, default) in self.inputs[kind].items()
                                   if of.endswith("!") and not default) + "}"
        value = SCALARS[kind]
        return f'"{value}"' if isinstance(value, str) else str(value).lower()

    def call(self, name):
        """A valid document for an operation, about things that do not exist."""
        kind, arguments, result = self.operations[name]
        needed = ", ".join(f"{argument}: {self.value(of)}" for argument, (of, default) in arguments.items()
                           if (of.endswith("!") and not default) or (name.endswith("ById") and argument == "id"))
        named = re.sub(r"[\[\]!]", "", result)
        selection = " { __typename }" if named in self.types or named in self.unions else ""
        return f"{kind} {{ {name}{f'({needed})' if needed else ''}{selection} }}"


def descriptions():
    """What the schema says of each operation, by name."""
    found = {}
    for block in re.findall(r"^type (?:Query|Mutation|Subscription) \{\n(.*?)^\}", FILE.read_text(), re.M | re.S):
        entry = re.compile(r'(?:"""(.*?)"""|"([^"\n]*)")?\s*^    (\w+)(?:\((?:[^()"]|"[^"]*")*\))?\s*:', re.M | re.S)
        for long, short, name in entry.findall(block):
            found[name] = long or short
    return found
