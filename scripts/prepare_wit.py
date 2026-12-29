#!/usr/bin/env python3
"""Fetch SDK and test dependencies without packaging checkout-specific paths."""

import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile


CONTRACT = Path(__file__).resolve().parents[1] / "third-party/tarantool-wit/wit"


def imported_version(wit):
    # SDKs can stay on a previous release while the host adds new interfaces.
    versions = set()
    for path in wit.glob("*.wit"):
        versions.update(re.findall(
            r"^\s*(?:include|import|use)\s+tarantool:tarantool/[\w-]+@([\w.+-]+)\b",
            path.read_text(), re.MULTILINE,
        ))
    if len(versions) > 1:
        raise ValueError(f"multiple Tarantool WIT versions in {wit}: {sorted(versions)}")
    return versions.pop() if versions else None


def contract_version(contract):
    world = contract / "world.wit"
    match = re.search(r"^package\s+tarantool:tarantool@([^;]+);", world.read_text(), re.MULTILINE)
    if not match:
        raise ValueError(f"missing Tarantool package version in {world}")
    return match[1]


def prepare(project, contract, source):
    if source not in ("auto", "registry"):
        raise ValueError(f"unknown TWR_WIT_SOURCE: {source}")
    wit = project / "wit"
    version = imported_version(wit)
    fetch = [os.environ.get("WKG") or "wkg", "fetch", "--type", "wasm"]
    if source == "registry" or not version or version != contract_version(contract):
        subprocess.run(fetch, cwd=project, check=True)
        return

    # wkg reads its manifest and lock from cwd, but writes deps beside the
    # supplied WIT. Keep both files in the distributed SDK unchanged.
    with tempfile.TemporaryDirectory() as scratch:
        stage = Path(scratch)
        manifest = (project / "wkg.toml").read_text()
        # Rebase the existing docs:adder and wasi:tls path overrides.
        manifest = re.sub(
            r'\bpath\s*=\s*"([^"]+)"',
            lambda m: "path = " + json.dumps(str((project / m[1]).resolve())),
            manifest,
        )
        if "[overrides]" not in manifest:
            raise ValueError(f"missing [overrides] in {project / 'wkg.toml'}")
        override = '"tarantool:tarantool" = { path = ' + json.dumps(str(contract)) + ' }'
        (stage / "wkg.toml").write_text(manifest.replace("[overrides]", "[overrides]\n" + override, 1))
        shutil.copyfile(project / "wkg.lock", stage / "wkg.lock")
        subprocess.run([*fetch, str(wit)], cwd=stage, check=True)


if __name__ == "__main__":
    try:
        prepare(Path(sys.argv[1]).resolve(), CONTRACT, os.environ.get("TWR_WIT_SOURCE", "auto"))
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        raise SystemExit(str(error)) from error
