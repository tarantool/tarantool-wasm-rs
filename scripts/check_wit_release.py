"""Check that the host and the SDKs can be rebuilt from published WIT."""

import hashlib
from pathlib import Path
import subprocess
import tempfile
import tomllib

from prepare_wit import CONTRACT, contract_version, imported_version


ROOT = Path(__file__).resolve().parents[1]


def git(*args, cwd=ROOT):
    return subprocess.check_output(["git", *args], cwd=cwd, text=True).strip()


def canonical_wit(path):
    return subprocess.check_output(["wasm-tools", "component", "wit", path, "--all-features"])


def check_sdk(project, version, digest):
    config = tomllib.loads((project / "wkg.toml").read_text())
    if "tarantool:tarantool" in config.get("overrides", {}):
        raise ValueError(f"{project}/wkg.toml overrides the published Tarantool package")
    lock = tomllib.loads((project / "wkg.lock").read_text())
    versions = [
        (p.get("registry"), v["requirement"], v["version"], v["digest"])
        for p in lock["packages"] if p["name"] == "tarantool:tarantool"
        for v in p["versions"]
    ]
    if versions != [("ghcr.io", f"={version}", version, digest)]:
        raise ValueError(f"{project}/wkg.lock must pin tarantool:tarantool@{version} from GHCR")


def check_release(directory):
    version = contract_version(CONTRACT)
    tag = f"v{version}"
    pinned = git("rev-parse", "HEAD:third-party/tarantool-wit")
    tagged = git("rev-parse", f"refs/tags/{tag}^{{commit}}", cwd=CONTRACT.parent)
    if pinned != tagged or git("rev-parse", "HEAD", cwd=CONTRACT.parent) != pinned:
        raise ValueError(f"third-party/tarantool-wit must be pinned to {tag}")

    # Older SDKs can depend on an earlier release still supported by the host.
    def published(release):
        package = directory / f"tarantool-{release}.wasm"
        if not package.exists():
            subprocess.run(["wkg", "get", f"tarantool:tarantool@{release}",
                            "--format", "wasm", "-o", package], check=True)
        return package

    # Encoder versions can change the bytes without changing the contract.
    if canonical_wit(CONTRACT) != canonical_wit(published(version)):
        raise ValueError(f"the WIT sources differ from tarantool:tarantool@{version} in GHCR")

    for manifest in git("ls-files", "guests/**/wkg.toml").splitlines():
        project = (ROOT / manifest).parent
        required = imported_version(project / "wit")
        if required:
            digest = hashlib.sha256(published(required).read_bytes()).hexdigest()
            check_sdk(project, required, "sha256:" + digest)
    print(f"Tarantool WIT {tag} and SDK locks match the published packages")


if __name__ == "__main__":
    try:
        with tempfile.TemporaryDirectory() as directory:
            check_release(Path(directory))
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        raise SystemExit(str(error)) from error
