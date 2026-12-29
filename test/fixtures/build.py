#!/usr/bin/env python3
"""Build Lua fixtures from the host WIT, using tarawasm for language projects."""

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
from functools import cache
from importlib.metadata import PackageNotFoundError, version
from pathlib import Path

from check_wit import ROOT, check, dependencies, dependency

HERE = Path(__file__).resolve().parent
OUT = ROOT / "target/test-fixtures"
IMAGES = json.loads((HERE / "images.json").read_text())
FLAGS = {"c": ["-Ibindings", "-O2"], "go": ["-scheduler=none", "-panic-unwind=explicit"]}
# WIT cannot represent nested instances, raw resources or a renamed instance re-export.
NO_WIT = {"nested", "fuel", "composition-methods", "composition-api"}


def fixtures():
    for path in (HERE / "wat").glob("*.wat"):
        yield path.stem, ("wat", path)
    yield "http", ("http", None)
    for world in HERE.glob("*/world.wit"):
        for lang in IMAGES:
            if (world.parent / lang).is_dir():
                yield f"{world.parent.name}-{lang}", (lang, world)


def select(items, targets):
    groups = {"all": set(items), "core": set(), "abi": set(), "wat": set()}
    for key, (lang, path) in items.items():
        if lang == "wat":
            groups["wat"].add(key)
        abi = False
        if lang in IMAGES:
            name = path.parent.name
            groups.setdefault(name, set()).add(key)
            abi = name in ("bridge", "values") and lang != "c"
        groups["abi" if abi else "core"].add(key)
    selected = set().union(*(groups.get(t, {t}) for t in targets))
    if selected - items.keys():
        raise ValueError(f"unknown fixtures: {sorted(selected - items.keys())}")
    return sorted(selected)


def sources(lang, path):
    if lang == "wat":
        return {"guest.wat": path}
    if lang == "http":
        return {"http.wasm": dependency("wasi:http")}
    files = {"wit/world.wit": path}
    for src in (path.parent / lang).iterdir():
        if src.is_file():
            dest = "wit/" + src.name if src.suffix == ".wit" else src.name
            files[dest] = src
    wit = "\n".join(p.read_text() for p in files.values() if p.suffix == ".wit")
    for dep in dependencies(wit, path.parent.name):
        subdir = ""
        if dep.parent.name.startswith("wasi-tls-"):
            subdir = "tls/"
        elif dep.parent.name.startswith("tarantool-tarantool-"):
            subdir = "tarantool/"
        files["wit/deps/" + subdir + dep.name] = dep
    return files


@cache
def toolchain(lang, config):
    image = IMAGES[lang]
    args = (lang, "--mode", "docker", "--image", image)
    # Keep the selected image private to this invocation, even on shared CI runners.
    env = dict(os.environ, TARAWASM_CONFIG_HOME=str(config))
    cli = (sys.executable, "-m", "tarawasm.cli", "--non-interactive", "toolchain")
    if subprocess.run(
        ["docker", "image", "inspect", image], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
    ).returncode:
        subprocess.run(
            [*cli, "setup", *args, "--install", "--yes"], cwd=config, env=env, check=True
        )
    subprocess.run([*cli, "use", *args], cwd=config, env=env, check=True)
    return env


def tls_contract(work):
    # The local TLS draft uses wasi:io@0.2.6. TCP and TLS must exchange the
    # same stream and pollable resource types, so resolve both against one IO.
    text = subprocess.check_output(
        [
            "wasm-tools",
            "component",
            "wit",
            "wit",
            "--features",
            "tls",
            "--merge-world-imports-based-on-semver",
            "tls",
        ],
        cwd=work,
        text=True,
    )
    # The encoded sockets dependency exposes this unstable function without
    # its feature gate. componentize-py's build-time linker doesn't provide it.
    (work / "tls.wit").write_text(
        "".join(
            line
            for line in text.splitlines(keepends=True)
            if not line.lstrip().startswith("network-error-code: func(")
        )
    )
    subprocess.run(
        [
            "wasm-tools",
            "component",
            "wit",
            "tls.wit",
            "--features",
            "tls",
            "--wasm",
            "-o",
            "wit.wasm",
        ],
        cwd=work,
        check=True,
    )
    return "wit.wasm"


def compile_guest(work, lang, world, config):
    def run(*args):
        subprocess.run(args, cwd=work, check=True)

    if lang == "wat":
        run("wasm-tools", "parse", "guest.wat", "-o", "guest.wasm")
    elif lang == "http":
        run(
            "wasm-tools",
            "component",
            "embed",
            "http.wasm",
            "-w",
            "imports",
            "--dummy",
            "--features",
            "informational-outbound-responses",
            "-o",
            "core.wasm",
        )
        run("wasm-tools", "component", "new", "core.wasm", "-o", "guest.wasm")
    else:
        env = toolchain(lang, config)

        def cli(*args):
            subprocess.run(
                [sys.executable, "-m", "tarawasm.cli", "--non-interactive", *args],
                cwd=work,
                env=env,
                check=True,
            )

        wit = tls_contract(work) if world == "tls" else "wit"
        cli("init", "--existing", "-l", lang, "--wit", wit, "--world", world)
        if lang in FLAGS:
            cli("bind")
        if (work / "requirements.txt").exists():
            run(
                sys.executable,
                "-m",
                "pip",
                "install",
                "--no-deps",
                "--no-binary=:all:",
                "--require-hashes",
                "-r",
                "requirements.txt",
                "--target",
                ".tarawasm/site-packages",
            )
        cli("build", "--out", "guest.wasm", "--", *FLAGS.get(lang, []))
    run("wasm-tools", "strip", "--all", "guest.wasm", "-o", "result.wasm")
    run("wasm-tools", "validate", "result.wasm")


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def build(key, lang, path, config, tools, only_check):
    files = sources(lang, path)
    world = key.rsplit("-", 1)[0]
    # A language-specific WIT file wraps or extends the shared world.
    if lang in IMAGES and any((path.parent / lang).glob("*.wit")):
        world = f"{lang}-{world}"
    output = OUT / "dist" / f"{key}.wasm"
    stamp = OUT / "stamps" / key
    with tempfile.TemporaryDirectory(dir=OUT) as tmp:
        work = Path(tmp)
        for dest, src in files.items():
            (work / dest).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(src, work / dest)
        if lang in IMAGES:
            check(work / "wit", world)
        elif lang == "wat" and key not in NO_WIT:
            check(path, "root")
        if only_check:
            if lang == "wat":
                subprocess.run(["wasm-tools", "validate", path], check=True)
            return
        if lang in IMAGES:
            pin = (HERE / "requirements.txt").read_text().strip()
            try:
                installed = "tarawasm==" + version("tarawasm")
            except PackageNotFoundError:
                installed = None
            if installed != pin:
                raise ValueError(
                    f"install {pin} with python3 -m pip install -r test/fixtures/requirements.txt"
                )
            tools = (*tools, pin, IMAGES[lang])
        inputs = [(dest, sha(src)) for dest, src in sorted(files.items())]
        digest = hashlib.sha256(repr((tools, key, inputs)).encode()).hexdigest()
        if stamp.is_file() and output.is_file() and stamp.read_text() == digest + " " + sha(output):
            print("cached", key, flush=True)
            return
        print("building", key, flush=True)
        compile_guest(work, lang, world, config)
        result = work / "result.wasm"
        if lang != "wat":
            check(result, "root", check_wasi=False)
        (work / "stamp").write_text(digest + " " + sha(result))
        # Only publish validated builds. A missing or stale stamp forces a rebuild.
        result.replace(output)
        (work / "stamp").replace(stamp)
        print("built", key, flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check-wit", action="store_true")
    parser.add_argument(
        "targets", nargs="*", help="core (default), abi, all, wat, contract or component"
    )
    args = parser.parse_args()
    items = dict(fixtures())
    targets = args.targets or ["all" if args.check_wit else "core"]
    key = "fixtures"
    try:
        selected = select(items, targets)
        for d in ("dist", "stamps"):
            (OUT / d).mkdir(parents=True, exist_ok=True)
        if not args.check_wit:
            # Compare with all fixtures so a partial build keeps other groups.
            for stamp in (OUT / "stamps").iterdir():
                if stamp.is_file() and stamp.name not in items:
                    (OUT / "dist" / f"{stamp.name}.wasm").unlink(missing_ok=True)
                    stamp.unlink(missing_ok=True)
        tools = (
            sha(HERE / "build.py"),
            sha(HERE / "check_wit.py"),
            subprocess.check_output(["wasm-tools", "--version"]),
        )
        with tempfile.TemporaryDirectory(dir=OUT) as config:
            for key in selected:
                build(key, *items[key], Path(config), tools, args.check_wit)
    except (OSError, subprocess.CalledProcessError, ValueError) as exc:
        raise SystemExit(f"{key}: {exc}") from exc
    if args.check_wit:
        print("WIT OK")


if __name__ == "__main__":
    main()
