"""Package the native release build, refusing a mislabeled binary or tag."""

import argparse
import platform
import subprocess
import tarfile
import tomllib
import zipfile
from pathlib import Path


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("tag")
parser.add_argument("directory", type=Path)
args = parser.parse_args()

root = Path(__file__).resolve().parents[1]
version = tomllib.loads((root / "Cargo.toml").read_text())["workspace"]["package"]["version"]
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
files = [binary, root / "README.md", root / "CHANGELOG.md", root / "LICENSE"]
args.directory.mkdir(parents=True, exist_ok=True)
if windows:
    with zipfile.ZipFile(args.directory / f"{name}.zip", "x", zipfile.ZIP_DEFLATED) as archive:
        for path in files:
            archive.write(path, f"{name}/{path.name}")
else:
    with tarfile.open(args.directory / f"{name}.tar.gz", "x:gz") as archive:
        for path in files:
            archive.add(path, f"{name}/{path.name}")
