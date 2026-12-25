#!/usr/bin/env python3
"""Collects the licenses of everything that is built into the app.

scripts/licenses.py           writes packaging/third-party-licenses.txt
scripts/licenses.py --check   fails if that file is out of date
"""
import json
import os
import re
import subprocess
import sys

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
OUT = os.path.join(ROOT, "packaging/third-party-licenses.txt")
# These packages leave their license out. The texts are from their repositories.
KEPT = {"https://github.com/madsmtm/objc2": "objc2", "https://github.com/matheusmota-dev-br/mathra": "mathra"}
HEAD = """Peekabyte itself is under the MIT license, and its font for formulas under the SIL Open
Font License. Both texts are next to this file. The app also contains the work of others
that is listed here. Where there is a choice of licenses, it is used under the MIT license.
"""
RUST = """The Rust Standard Library
Copyrights in the Rust Standard Library are retained by their contributors. It is under
the MIT license or the Apache License 2.0. The notices for all of its parts are at
https://doc.rust-lang.org/stable/COPYRIGHT-library.html
"""


def run(*command):
    return subprocess.run(command, cwd=ROOT, check=True, capture_output=True, text=True).stdout


def texts(package):
    """The license to use, and what applies to parts of the package besides."""
    folder = os.path.dirname(package["manifest_path"])
    names = sorted(os.listdir(folder))
    own = [n for n in names if re.fullmatch(r"(?i)licen[sc]e(-mit)?(\.\w+)?", n)] or [n for n in names if re.match(r"(?i)licen[sc]e", n)]
    paths = [os.path.join(folder, n) for n in own[:1]]
    if not paths:
        paths = [os.path.join(ROOT, "packaging/licenses", KEPT[package["repository"]] + ".txt")]
    paths += [p for p in [os.path.join(folder, "src/unicode_tables/LICENSE-UNICODE")] if os.path.exists(p)]
    return "\n\n".join(open(p, encoding="utf-8").read().strip() for p in paths)


def collect():
    tree = run("cargo", "tree", "--locked", "-p", "peekabyte", "-e", "normal,no-proc-macro", "--target", "aarch64-apple-darwin", "--prefix", "none", "--format", "{p}")
    used = {tuple(line.split()[:2]) for line in tree.splitlines() if line.strip()}
    packages = json.loads(run("cargo", "metadata", "--locked", "--format-version", "1"))["packages"]
    others = [p for p in packages if p["source"] and (p["name"], "v" + p["version"]) in used]
    # All but the two packages of the app itself.
    assert len(others) == len(used) - 2, "every package has a license"
    groups = {}
    for package in sorted(others, key=lambda p: p["name"]):
        groups.setdefault(texts(package), []).append(f"{package['name']} {package['version']} ({package['license']})")
    line = "-" * 80
    parts = [HEAD, RUST] + ["\n".join(names) + "\n\n" + text + "\n" for text, names in groups.items()]
    return f"\n{line}\n\n".join(parts)


new = collect()
if "--check" in sys.argv:
    old = open(OUT, encoding="utf-8").read() if os.path.exists(OUT) else ""
    if old != new:
        sys.exit("packaging/third-party-licenses.txt is out of date. Run scripts/licenses.py.")
else:
    open(OUT, "w", encoding="utf-8").write(new)
