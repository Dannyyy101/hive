#!/usr/bin/env python3
"""Collects the license notices that ship with every release into one folder:

    THIRD_PARTY_LICENSES.html  every crate in the binary and its license
                               (cargo-about, packaging/about.toml)
    NOTICE-<crate>             NOTICE files of those crates; Apache-2.0
                               requires passing them on, and typst-assets
                               lists the licenses of its bundled fonts there
    LICENSE-<icon set>         the icon sets in assets/icons/

Needs cargo-about on PATH. Run from anywhere:

    python3 packaging/notices.py <out-dir>
"""

import json
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PACKAGING = ROOT / "packaging"


def runtime_packages(metadata):
    """Packages reachable from the root crate through normal dependencies,
    i.e. compiled into the binary (build scripts and tests left out)."""
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    seen, pending = set(), [metadata["resolve"]["root"]]
    while pending:
        node = nodes[pending.pop()]
        if node["id"] in seen:
            continue
        seen.add(node["id"])
        for dep in node["deps"]:
            if any(kind["kind"] is None for kind in dep["dep_kinds"]):
                pending.append(dep["pkg"])
    return [p for p in metadata["packages"] if p["id"] in seen]


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    out = Path(sys.argv[1]).resolve()
    out.mkdir(parents=True, exist_ok=True)

    subprocess.run(
        ["cargo", "about", "generate", "--locked",
         "-c", PACKAGING / "about.toml", PACKAGING / "about.hbs",
         "-o", out / "THIRD_PARTY_LICENSES.html"],
        cwd=ROOT, check=True,
    )  # fmt: skip

    metadata = json.loads(
        subprocess.run(
            ["cargo", "metadata", "--format-version", "1", "--locked"],
            cwd=ROOT, check=True, capture_output=True,
        ).stdout
    )  # fmt: skip
    for package in runtime_packages(metadata):
        if package["source"] is None:  # Hive's own crates: LICENSE covers them.
            continue
        folder = Path(package["manifest_path"]).parent
        for notice in sorted(folder.glob("NOTICE*")):
            if notice.is_file():
                name = f"{notice.stem}-{package['name']}{notice.suffix}"
                shutil.copyfile(notice, out / name)
                print(f"notice: {package['name']} {package['version']}")

    for license in sorted((ROOT / "assets" / "icons").glob("LICENSE-*")):
        shutil.copyfile(license, out / license.name)


if __name__ == "__main__":
    main()
