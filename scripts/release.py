"""Publish a release: raise the version, tag it once CI passes, and publish
what the release workflow built.

Run it again after a failure: a version that was not published yet is gone on
with instead of raising it again.
"""

import argparse
import datetime
import json
import re
import subprocess
import sys
import time
import tomllib
from pathlib import Path


root = Path(__file__).resolve().parents[1]
changed = ["Cargo.toml", "Cargo.lock", "CHANGELOG.md", "README.md"]


def run(*command):
    if subprocess.run(command, cwd=root).returncode != 0:
        sys.exit(f"release: {' '.join(command)} failed")


def read(*command):
    return subprocess.check_output(command, cwd=root, text=True).strip()


def succeeds(*command):
    return subprocess.run(command, cwd=root, capture_output=True).returncode == 0


def published(version):
    command = ["gh", "release", "view", f"v{version}", "--json", "isDraft"]
    view = subprocess.run(command, cwd=root, capture_output=True, text=True)

    if view.returncode == 0:
        return not json.loads(view.stdout)["isDraft"]

    # Not being able to ask is no answer.
    if "release not found" not in view.stderr:
        sys.exit(f"release: {view.stderr.strip()}")

    return False


def next_version(current):
    """A minor version when something was added since `current`, else a patch."""
    subjects = read("git", "log", "--format=%s", f"v{current}..HEAD")
    major, minor, patch = map(int, current.split("."))

    if re.search(r"^(feat(\(.+?\))?|\w+(\(.+?\))?!):", subjects, re.MULTILINE):
        return f"{major}.{minor + 1}.0"

    return f"{major}.{minor}.{patch + 1}"


def notes(heading):
    changelog = (root / "CHANGELOG.md").read_text(encoding="utf-8")
    section = rf"^## {re.escape(heading)}(?: [^\n]*)?\n(.*?)(?=^## |\Z)"
    found = re.search(section, changelog, re.MULTILINE | re.DOTALL)

    return found[1].strip() if found else ""


def replace(name, old, new):
    path = root / name
    text = path.read_text(encoding="utf-8")

    if text.count(old) != 1:
        sys.exit(f"release: {name} does not have {old!r} once")

    path.write_text(text.replace(old, new), encoding="utf-8", newline="\n")


def raise_version(current, version):
    today = datetime.date.today().isoformat()

    try:
        replace("Cargo.toml", f'\nversion = "{current}"\n', f'\nversion = "{version}"\n')
        replace("CHANGELOG.md", "## Unreleased\n", f"## Unreleased\n\n## {version} ({today})\n")
        replace("README.md", f"rumbo update {current} ", f"rumbo update {version} ")
        replace("README.md", f"--tag v{current}`", f"--tag v{version}`")
        run("cargo", "update", "--workspace", "--quiet")
        run("make", "check")
    except BaseException:
        # The tree was clean, so this takes back only what was done here.
        run("git", "restore", *changed)
        raise

    run("git", "commit", "--quiet", "-m", f"chore: release rumbo {version}", "--", *changed)


def wait(workflow, *which):
    """Waits for the run of a workflow, and stops here unless it passes."""
    command = ["gh", "run", "list", "--workflow", workflow, "--event", "push", *which]

    # GitHub takes a moment to start it.
    for _ in range(30):
        if runs := json.loads(read(*command, "--limit", "1", "--json", "databaseId,url")):
            break

        time.sleep(5)
    else:
        sys.exit(f"release: {workflow} did not start; run make release again to go on")

    print(f"waiting for {runs[0]['url']}", flush=True)
    watch = ["gh", "run", "watch", str(runs[0]["databaseId"]), "--exit-status", "--interval", "30"]

    if subprocess.run(watch, cwd=root, stdout=subprocess.DEVNULL).returncode != 0:
        sys.exit(f"release: {workflow} did not pass, and nothing was published: {runs[0]['url']}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version", nargs="?", help="such as 1.2.3, instead of the next one")
    asked = parser.parse_args().version

    if asked and not re.fullmatch(r"\d+\.\d+\.\d+", asked):
        parser.error("a version is three numbers, such as 1.2.3")

    if read("git", "branch", "--show-current") != "main":
        sys.exit("release: a release is made from main")

    if read("git", "status", "--porcelain"):
        sys.exit("release: there are changes that are not committed")

    run("git", "fetch", "--quiet", "--tags", "origin", "main")

    if not succeeds("git", "merge-base", "--is-ancestor", "origin/main", "HEAD"):
        sys.exit("release: main does not have all that is in origin/main; pull first")

    manifest = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    current = manifest["workspace"]["package"]["version"]
    version = asked or (next_version(current) if published(current) else current)
    tag = f"v{version}"
    raising = version != current

    if raising and [*map(int, version.split("."))] < [*map(int, current.split("."))]:
        sys.exit(f"release: {version} is older than {current}")

    if not raising and published(version):
        sys.exit(f"release: {version} is published already")

    text = notes("Unreleased" if raising else version)

    if not text:
        sys.exit("release: CHANGELOG.md says nothing of what changes")

    print(f"rumbo {version}\n\n{text}\n\nPublish it? [y/N] ", end="", flush=True)

    if sys.stdin.readline().strip().lower() != "y":
        sys.exit("release: nothing was done")

    if raising:
        raise_version(current, version)

    # A tag that was pushed stays as it is, so it is only made of what passed
    # on every system.
    if not succeeds("git", "rev-parse", "--verify", f"refs/tags/{tag}"):
        commit = read("git", "rev-parse", "HEAD")

        run("git", "push", "--quiet", "origin", f"{commit}:refs/heads/main")
        wait("ci.yml", "--commit", commit)
        run("git", "tag", "-a", tag, "-m", f"rumbo {version}", commit)

    run("git", "push", "--quiet", "origin", f"refs/tags/{tag}")
    wait("release.yml", "--branch", tag)
    run("gh", "release", "edit", tag, "--draft=false", "--latest")


main()
