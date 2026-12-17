"""Exercise the native installer against a packaged release without network access."""

import hashlib
import os
import subprocess
import sys
import tempfile
from pathlib import Path


root = Path(__file__).resolve().parents[1]
windows = os.name == "nt"
(archive,) = Path(sys.argv[1]).resolve().glob("rumbo-*")
version = archive.name.removeprefix("rumbo-").rsplit("-", 2)[0]

with tempfile.TemporaryDirectory() as directory:
    home = Path(directory).resolve()
    env = dict(os.environ, RUMBO_VERSION=version, ARCHIVE=str(archive), FIXTURES=str(home))
    env.pop("RUMBO_UPDATE_FROM", None)
    if windows:
        env["LOCALAPPDATA"] = str(home)
        binary = home / "Programs" / "rumbo" / "rumbo.exe"
        install = ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", r"""
            $ErrorActionPreference = 'Stop'
            function Invoke-WebRequest([switch]$UseBasicParsing, $Uri, $OutFile) {
                $name = ($Uri -split '/')[-1]
                if ($name -eq 'SHA256SUMS') {
                    Copy-Item (Join-Path $env:FIXTURES $name) $OutFile
                } elseif ($name -eq (Split-Path $env:ARCHIVE -Leaf)) {
                    Copy-Item $env:ARCHIVE $OutFile
                } else {
                    throw 'Unexpected asset'
                }
            }
            Get-Content -Raw ./install.ps1 | Invoke-Expression
        """]
    else:
        env["HOME"] = str(home)
        env["PATH"] = str(home) + os.pathsep + env["PATH"]
        binary = home / ".local" / "bin" / "rumbo"
        curl = home / "curl"
        curl.write_text('''#!/bin/sh
while [ "$#" -gt 2 ]; do shift; done
case ${2##*/} in
    SHA256SUMS) cp "$FIXTURES/SHA256SUMS" "$1" ;;
    "${ARCHIVE##*/}") cp "$ARCHIVE" "$1" ;;
    *) exit 1 ;;
esac
''')
        curl.chmod(0o755)
        install = ["sh", "install.sh"]

    manifest = home / "SHA256SUMS"
    with archive.open("rb") as asset:
        digest = hashlib.file_digest(asset, "sha256").hexdigest()

    manifest.write_text(f"{digest}  {archive.name}\n")
    subprocess.run(install, cwd=root, env=env, check=True)
    # The PowerShell download stub lives in this shell, not in child shells.
    update = install if windows else [binary, "update", version]
    subprocess.run(update, cwd=root, env=env, check=True)

    manifest.write_text(f"{'0' * 64}  {archive.name}\n")
    failed = subprocess.run(update, cwd=root, env=env, capture_output=True)
    if failed.returncode == 0 or b"checksum mismatch" not in failed.stderr.lower():
        raise SystemExit("expected a checksum error")

    output = subprocess.check_output([binary, "version"], env=env, text=True)
    if output.strip() != f"rumbo {version}":
        raise SystemExit("the installed version did not survive a bad download")
