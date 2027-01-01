#!/usr/bin/env python3
"""Collects the licences of everything from others that is built into our programs.

    python3 packaging/licenses.py <target> <file>

<target> is what the programs are for, such as x86_64-pc-windows-msvc. The licences are taken
from the sources that cargo has downloaded to build them. What else belongs to this repository is
downloaded now, because cargo tells nothing without it. It fails if a library comes without the
text of its licence and none is in the folder licenses beside this.
"""

import json
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

OURS = ["meshnet-agent", "meshnet-cli", "meshnet-desktop"]
NAMES = ("license", "licence", "copying", "copyright", "notice", "unlicense")
ADDED = Path(__file__).resolve().parent / "licenses"


def metadata(target):
    command = ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target]
    root = Path(__file__).resolve().parent.parent
    return json.loads(subprocess.run(command, cwd=root, check=True, stdout=subprocess.PIPE).stdout)


def built_in(data):
    """What ends up in a program: not what only helps to build or to test it."""
    crates = {crate["id"]: crate for crate in data["packages"]}
    needs = {node["id"]: node["deps"] for node in data["resolve"]["nodes"]}
    todo = [id for id, crate in crates.items() if crate["name"] in OURS]
    seen = set(todo)
    while todo:
        for need in needs[todo.pop()]:
            crate = crates[need["pkg"]]
            normal = any(kind["kind"] is None for kind in need["dep_kinds"])
            helps_to_build = any("proc-macro" in target["kind"] for target in crate["targets"])
            if normal and not helps_to_build and need["pkg"] not in seen:
                seen.add(need["pkg"])
                todo.append(need["pkg"])
    found = [crates[id] for id in seen if crates[id]["source"]]
    return sorted(found, key=lambda crate: (crate["name"], crate["version"]))


def texts(crate):
    folder = Path(crate["manifest_path"]).parent
    files = {file for file in folder.iterdir() if file.is_file() and file.name.lower().startswith(NAMES)}
    if crate["license_file"]:
        files.add(folder / crate["license_file"])
    # Some come without one, and one has a library of Microsoft in it. Ours are named like the
    # library, or like the repository that it shares with others.
    repository = (crate["repository"] or "").rstrip("/").split("/")[-1].removesuffix(".git")
    files.update(file for name in (crate["name"], repository) if (file := ADDED / f"{name}.txt").exists())
    return [clean(file) for file in sorted(files)]


def clean(file):
    lines = file.read_text(encoding="utf-8", errors="replace").splitlines()
    return "\n".join(line.rstrip() for line in lines).strip()


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    target, output = sys.argv[1:]
    users = defaultdict(list)
    users[clean(ADDED / "rust.txt")].append("The standard library of Rust (MIT OR Apache-2.0)")
    if "musl" in target:
        users[clean(ADDED / "musl.txt")].append("The C library musl (MIT)")
    crates = built_in(metadata(target))
    without = []
    for crate in crates:
        name = f"{crate['name']} {crate['version']} ({crate['license']})"
        found = texts(crate)
        if not found:
            without.append(f"{name}, {crate['repository']}")
        for text in found:
            users[text].append(name)
    if without:
        sys.exit(f"Without their licence. Put the texts into {ADDED}:\n" + "\n".join(without))
    parts = [f"MeshNet contains the work of others. These are the licences of {len(crates)} libraries."]
    parts += ["\n".join(names) + f"\n{'-' * 80}\n" + text for text, names in users.items()]
    text = f"\n\n{'=' * 80}\n".join(parts) + "\n"
    Path(output).write_bytes(text.encode())
    print(f"{output}: {len(crates)} libraries")


if __name__ == "__main__":
    main()
