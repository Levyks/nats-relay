"""Writes the licenses of the crates that are compiled into a program.

    python licenses.py OUTPUT PACKAGE:TARGET...

Only what is linked counts: no crates for tests and none for building.
"""

import json
import re
import subprocess
import sys
from pathlib import Path

LICENSE = re.compile(r"^(licen[sc]e|copying|copyright|notice|unlicense|ofl)", re.IGNORECASE)


def linked(package, target):
    """The crates from elsewhere that `package` is made of on `target`."""
    said = subprocess.run(
        ["cargo", "metadata", "--format-version=1", "--locked", f"--filter-platform={target}"],
        check=True, capture_output=True,
    ).stdout
    data = json.loads(said)
    packages = {each["id"]: each for each in data["packages"]}
    nodes = {each["id"]: each for each in data["resolve"]["nodes"]}
    waiting = [id for id in data["workspace_members"] if packages[id]["name"] == package]
    if not waiting:
        sys.exit(f"no package {package}")
    seen = set(waiting)
    while waiting:
        for dep in nodes[waiting.pop()]["deps"]:
            normal = any(kind["kind"] is None for kind in dep["dep_kinds"])
            if normal and dep["pkg"] not in seen:
                seen.add(dep["pkg"])
                waiting.append(dep["pkg"])
    return {id: packages[id] for id in seen if packages[id]["source"]}


def texts(crate):
    folder = Path(crate["manifest_path"]).parent
    files = {path for path in folder.rglob("*") if path.is_file() and LICENSE.match(path.name)
             and path.suffix.lower() not in {".rs", ".py", ".html"}}
    if crate["license_file"]:
        files.add((folder / crate["license_file"]).resolve())
    for path in sorted(files):
        yield path.read_text("utf-8", errors="replace").replace("\r\n", "\n").strip()


def main():
    output, *programs = sys.argv[1:]
    crates = {}
    for program in programs:
        crates.update(linked(*program.split(":")))
    crates = sorted(crates.values(), key=lambda crate: (crate["name"], crate["version"]))

    by_text = {}
    out = ["This program contains the following open source crates.", ""]
    for crate in crates:
        name = f"{crate['name']} {crate['version']}"
        where = crate["repository"] or f"https://crates.io/crates/{crate['name']}"
        out.append(f"{name}  ({crate['license'] or 'see its text'})  {where}")
        for text in texts(crate):
            by_text.setdefault(text, []).append(name)
    for text, names in by_text.items():
        out += ["", "=" * 80, ", ".join(dict.fromkeys(names)), "=" * 80, "", text]
    Path(output).write_text("\n".join(out) + "\n", "utf-8", newline="\n")
    print(f"{len(crates)} crates, {len(by_text)} texts")


main()
