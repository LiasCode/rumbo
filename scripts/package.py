"""Package the native release build, refusing a mislabeled binary or tag."""

import argparse
import platform
import re
import subprocess
import tarfile
import tempfile
import tomllib
import zipfile
from pathlib import Path


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("tag")
parser.add_argument("directory", type=Path)
args = parser.parse_args()

root = Path(__file__).resolve().parents[1]
package = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]
version = package["version"]
if args.tag != f"v{version}":
    parser.error(f"expected tag v{version}")

system = platform.system().lower()
machine = platform.machine().lower()
arch = {"amd64": "amd64", "x86_64": "amd64", "aarch64": "arm64", "arm64": "arm64"}[machine]
windows = system == "windows"
binary = root / "target" / "release" / ("rumbo.exe" if windows else "rumbo")
if subprocess.check_output([binary, "version"], text=True).strip() != f"rumbo {version}":
    parser.error("rebuild rumbo with cargo build --release --locked")

name = f"rumbo-{version}-{system}-{arch}"
with tempfile.TemporaryDirectory() as directory:
    # The archive has no source tree. Point its README at the matching tag.
    readme = Path(directory) / "README.md"
    source = (root / "README.md").read_text(encoding="utf-8")
    def release_link(match):
        path = match[1]
        target = root / path
        if not target.exists():
            parser.error(f"missing README target: {path}")

        kind = "tree" if target.is_dir() else "blob"
        return f"]({package['repository']}/{kind}/{args.tag}/{path}"

    linked = re.sub(r"\]\(((?:docs|examples|evals)/[^)#]+)", release_link, source)
    readme.write_text(linked, encoding="utf-8")

    files = [binary, readme, root / "CHANGELOG.md", root / "LICENSE"]
    args.directory.mkdir(parents=True, exist_ok=True)
    if windows:
        with zipfile.ZipFile(args.directory / f"{name}.zip", "x", zipfile.ZIP_DEFLATED) as archive:
            for path in files:
                archive.write(path, f"{name}/{path.name}")
    else:
        with tarfile.open(args.directory / f"{name}.tar.gz", "x:gz") as archive:
            for path in files:
                archive.add(path, f"{name}/{path.name}")
