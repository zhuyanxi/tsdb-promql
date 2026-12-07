#!/usr/bin/env python3
"""Extracts upstream's parser test cases into a committed fixture.

The reference is Prometheus' own `promql/parser/parse_test.go` at the revision this
crate's grammar was ported against, not a hand-written list: a fixture we author
ourselves can only confirm what we already believe.

Only `testExpr` is extracted. `testSeries` covers series descriptions
(`metric{a="b"} 1+1x10`), which this crate does not parse yet — that belongs to the
conformance harness (TSDB-67).

The script needs the network once, to download the Go file; the fixture it writes is
committed, so the test that consumes it runs offline. Re-running with `--refresh`
re-downloads and rewrites the file, which is the only way the provenance can change.
"""

import hashlib
import json
import pathlib
import subprocess
import sys

OWNER = "prometheus"
REPO = "prometheus"
REPOSITORY = f"https://github.com/{OWNER}/{REPO}"
COMMIT = "ccdfcea89903f5966d3f6b73631f1b37f907dbeb"
PATH = "promql/parser/parse_test.go"
URL = f"https://raw.githubusercontent.com/{OWNER}/{REPO}/{COMMIT}/{PATH}"
CACHE = pathlib.Path("/tmp/prometheus-parse_test.go")


def fetch() -> str:
    if CACHE.exists() and "--refresh" not in sys.argv:
        return CACHE.read_text()
    print(f"downloading {URL}", file=sys.stderr)
    result = subprocess.run(
        ["curl", "-sS", "-m", "60", URL], capture_output=True, text=True, check=True
    )
    if "package parser" not in result.stdout:
        raise SystemExit("download did not look like a Go source file")
    CACHE.write_text(result.stdout)
    return result.stdout


def region(source: str, start_marker: str, end_marker: str) -> str:
    start = source.index(start_marker)
    end = source.index(end_marker, start)
    return source[start:end]


def decode_go_string(literal: str) -> str:
    """Decodes one Go string literal, raw or interpreted."""
    if literal.startswith("`"):
        return literal[1:-1]
    body = literal[1:-1]
    out = []
    index = 0
    simple = {
        "a": "\a", "b": "\b", "f": "\f", "n": "\n", "r": "\r",
        "t": "\t", "v": "\v", "\\": "\\", '"': '"', "'": "'",
    }
    while index < len(body):
        character = body[index]
        if character != "\\":
            out.append(character)
            index += 1
            continue
        index += 1
        escape = body[index]
        if escape in simple:
            out.append(simple[escape])
            index += 1
        elif escape == "x":
            out.append(chr(int(body[index + 1:index + 3], 16)))
            index += 3
        elif escape == "u":
            out.append(chr(int(body[index + 1:index + 5], 16)))
            index += 5
        elif escape == "U":
            out.append(chr(int(body[index + 1:index + 9], 16)))
            index += 9
        else:
            raise ValueError(f"unknown escape \\{escape}")
    return "".join(out)


def take_literal(text: str):
    """Reads one Go string literal, returning it and how much of `text` it used."""
    if text.startswith("`"):
        closing = text.index("`", 1)
        return text[: closing + 1], closing + 1
    if text.startswith('"'):
        cursor = 1
        while cursor < len(text):
            if text[cursor] == "\\":
                cursor += 2
                continue
            if text[cursor] == '"':
                break
            cursor += 1
        return text[: cursor + 1], cursor + 1
    return None, 0


def extract_cases(source: str) -> list:
    """Pulls `input:` and `fail: true` out of the `testExpr` slice."""
    import re

    block = region(source, "var testExpr = []struct {", "var testSeries = []struct {")
    # One entry per `\n\t{` … `\n\t},` pair; gofmt writes the closing brace at one tab.
    entry_pattern = re.compile(r"\n\t\{\n(.*?)\n\t\},", re.S)
    fail_pattern = re.compile(r"fail:\s*true")

    cases = []
    for match in entry_pattern.finditer(block):
        body = match.group(1)
        marker = body.find("input:")
        if marker == -1:
            continue
        rest = body[marker + len("input:"):].lstrip()

        # Go builds some inputs by concatenation, because the case is about the
        # delimiter itself: `input: "`" + `raw` + "`"`.
        expression = ""
        while True:
            literal, consumed = take_literal(rest)
            if literal is None:
                break
            expression += decode_go_string(literal)
            rest = rest[consumed:].lstrip()
            if not rest.startswith("+"):
                break
            rest = rest[1:].lstrip()
        if not expression and not rest.startswith(("`", '"')):
            continue

        cases.append({"input": expression, "valid": not fail_pattern.search(body)})
    return cases


def main() -> None:
    source = fetch()
    cases = extract_cases(source)
    digest = hashlib.sha256(source.encode()).hexdigest()
    fixture = {
        "provenance": {
            "repository": REPOSITORY,
            "path": PATH,
            "commit": COMMIT,
            "sha256": digest,
            "generated_by": "scripts/gen_parser_fixture.py",
        },
        "cases": cases,
    }
    root = pathlib.Path(__file__).resolve().parent.parent
    target = root / "tests/data/upstream-parser.json"
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(json.dumps(fixture, indent=1, ensure_ascii=False) + "\n")
    valid = sum(1 for case in cases if case["valid"])
    print(
        f"wrote {target}: {len(cases)} cases ({valid} valid, {len(cases) - valid} invalid), "
        f"source sha256 {digest[:16]}…"
    )


if __name__ == "__main__":
    main()
