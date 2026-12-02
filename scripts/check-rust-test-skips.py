#!/usr/bin/env python3
"""Reject early successful returns in rustfmt-formatted Rust test functions."""

import re
import subprocess
import sys
from pathlib import Path

TEST = re.compile(r"^( *)#\[(?:[\w:]+::)?test\b")
FUNCTION = re.compile(r"^( *)(?:async )?fn (\w+)\b")
SUCCESS = re.compile(r"\breturn\s*(?:\(\)|Ok\(\(\)\))?\s*(?:[;}]|$)")
CALLBACK = re.compile(r"\bfn \w+\s*\(|\bmove\s*\|[^|]*\||\basync move\s*\{")


def check(source):
    marked = body = nested = None
    errors = []
    for number, line in enumerate(source.splitlines(), 1):
        code = line.partition("//")[0].rstrip()
        if not code.strip():
            continue
        indent = len(code) - len(code.lstrip())
        if body is not None and indent <= body and code.lstrip().startswith("}"):
            body = nested = None
        if body is not None:
            if nested is not None and indent <= nested:
                nested = None
            if nested is None and CALLBACK.search(code) and code.endswith("{"):
                nested = indent
            if nested is None and SUCCESS.search(code):
                errors.append((number, name))
            continue
        if match := TEST.match(code):
            marked = len(match[1])
        elif marked is not None and (match := FUNCTION.match(code)) and len(match[1]) == marked:
            name = match[2]
            body, marked = marked, None
            if SUCCESS.search(code):
                errors.append((number, name))
        elif marked is not None and indent == marked and not code.lstrip().startswith("#"):
            marked = None
    return errors


def main():
    if sys.argv[1:] == ["--self-test"]:
        def sample(body):
            return '#[tokio::test]\nasync fn example() {\n' + body + '\n}'
        assert check(sample('    let Ok(url) = std::env::var("URL") else { return };'))
        assert check(sample('    if setup().is_err() { return Ok(()); }'))
        assert not check(sample('    setup().expect("required fixture");'))
        assert not check(sample('    if invalid() { return Err(error); }'))
        assert not check(sample('    spawn(move || {\n        return;\n    });'))
        return 0
    files = subprocess.check_output(["git", "ls-files", "-z", "--", "rust/**/*.rs"]).split(b"\0")
    count = 0
    for filename in filter(None, files):
        path = Path(filename.decode())
        for line, name in check(path.read_text(encoding="utf-8")):
            print(f"{path}:{line}: {name} returns success early. Assert its prerequisites or run it explicitly as an ignored test.")
            count += 1
    return int(bool(count))


if __name__ == "__main__":
    sys.exit(main())
