"""Resolve fixture dependencies from the host's prepared WIT and lock file."""

import hashlib
import json
import subprocess
import tomllib
from functools import cache
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
WIT = ROOT / "wit"


def interfaces(path, world):
    data = json.loads(
        subprocess.check_output(
            ["wasm-tools", "component", "wit", path, "--all-features", "--json"]
        )
    )
    selected = next((w for w in data["worlds"] if w["name"] == world), None)
    if selected is None:
        raise ValueError(f"no world {world!r} in {path}")
    for direction in ("imports", "exports"):
        for entry in selected[direction].values():
            if "interface" not in entry:
                continue
            interface = data["interfaces"][entry["interface"]["id"]]
            package = data["packages"][interface["package"]]["name"]
            name, _, version = package.partition("@")
            if name.startswith("wasi:") or (
                direction == "imports" and name in ("tarantool:tarantool", "docs:adder")
            ):
                yield direction, f"{name}/{interface['name']}", version


@cache
def host_versions():
    result = {}
    for direction, name, version in interfaces(WIT, "adder"):
        result.setdefault((direction, name), set()).add(version)
        # The lock file records versions by package, not by interface.
        result.setdefault(name.partition("/")[0], set()).add(version)
    return result


def check(path, world, *, check_wasi=True):
    for direction, name, version in interfaces(path, world):
        # Adapters can add older WASI imports. Check the declared guest world
        # for WASI, and the Tarantool APIs both before and after compiling.
        if not check_wasi and name.startswith("wasi:"):
            continue
        if world == "command" and direction == "exports" and name == "wasi:cli/run":
            # The Preview 1 adapter provides this specific version.
            versions = ("0.2.3",)
        else:
            # Standalone WAT fixtures without host interfaces need no WIT checkout.
            versions = host_versions().get((direction, name), ())
        if version not in versions:
            expected = ", ".join(sorted(versions)) or "no such interface"
            raise ValueError(f"{world} {direction} {name}@{version}, expected {expected}")


@cache
def dependency(name):
    lock = tomllib.loads((ROOT / "wkg.lock").read_text())
    versions = [v for p in lock["packages"] if p["name"] == name for v in p["versions"]]
    if len(versions) != 1:
        raise ValueError(f"expected one locked version of {name}")
    (version,) = versions
    if version["version"] not in host_versions().get(name, ()):
        raise ValueError(f"{name} in wkg.lock differs from the host world")
    path = WIT / "deps" / f"{name.replace(':', '-')}-{version['version']}.wasm"
    if "sha256:" + hashlib.sha256(path.read_bytes()).hexdigest() != version["digest"]:
        raise ValueError(f"{path} differs from wkg.lock")
    return path


@cache
def tarantool_files():
    versions = host_versions().get("tarantool:tarantool", ())
    if len(versions) != 1:
        raise ValueError("expected one version of tarantool:tarantool in the host world")
    (version,) = versions
    source = ROOT / "third-party/tarantool-wit/wit"
    prepared = WIT / "deps" / f"tarantool-tarantool-{version}"
    files = sorted(prepared.glob("*.wit"))
    # A developer can change the submodule without changing the package version.
    if not files or [p.name for p in files] != sorted(p.name for p in source.glob("*.wit")):
        raise ValueError(f"WIT files in {prepared} differ from {source}, run just wit-fetch")
    for path in files:
        if path.read_bytes() != (source / path.name).read_bytes():
            raise ValueError(f"{path} differs from {source / path.name}, run just wit-fetch")
    return files


def dependencies(wit, name):
    if "import docs:adder/" in wit:
        yield WIT / "host.wit"
    if "tarantool:tarantool/" in wit or "import docs:adder/" in wit:
        yield from tarantool_files()
    # The Preview 1 adapter test supplies its own wasi:cli/run@0.2.3.
    if "wasi:" in wit and name != "command":
        yield dependency("wasi:cli")
    if name == "tls":
        # The TLS override uses an older wasi:io than the copy embedded in wasi:cli.
        yield dependency("wasi:io")
        yield from (WIT / "deps").glob("wasi-tls-*/*.wit")
