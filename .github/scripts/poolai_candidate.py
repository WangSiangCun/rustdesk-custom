"""Validate a PoolAIDesk candidate. Only trusted main can create a tag."""
import argparse
import os
import re
import subprocess
import tomllib
from pathlib import Path

VERSION = r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)"
PREFIX = "poolai-v"


def git(*args):
    return subprocess.check_output(["git", *args], text=True, encoding="utf-8").strip()


def version_code(text):
    rows = re.findall(r"^version: (" + VERSION + r")\+([1-9][0-9]*)[ \t]*$", text, re.M)
    if len(rows) != 1:
        raise ValueError("expected one Flutter version and positive build number")
    version, code = rows[0]
    return version, int(code)


def validate():
    version, code = version_code(Path("flutter/pubspec.yaml").read_text(encoding="utf8"))
    lock = tomllib.loads(Path("Cargo.lock").read_text(encoding="utf8"))["package"]
    for file in ["Cargo.toml", "libs/portable/Cargo.toml"]:
        package = tomllib.loads(Path(file).read_text(encoding="utf8"))["package"]
        locked = [p["version"] for p in lock if p["name"] == package["name"]]
        if package["version"] != version or locked != [version]:
            raise ValueError(f"version mismatch: {file}, Cargo.lock or Flutter")
    build = Path(".github/workflows/flutter-build.yml").read_text(encoding="utf8")
    if re.findall(r'^  VERSION: "([^"]+)"$', build, re.M) != [version]:
        raise ValueError("builder version mismatch")
    notes = Path("deploy/jenkins/notes.txt").read_text(encoding="utf8").splitlines()
    if not notes or not notes[0].startswith(f"PoolAIDesk {version}（{code}）"):
        raise ValueError("release notes header mismatch")
    return version, code


def remote():
    refs = {}
    for line in git("ls-remote", "--refs", "origin", "refs/heads/main", "refs/tags/poolai-v*").splitlines():
        oid, ref = line.split()
        refs[ref] = oid
    return refs


def number(version):
    return tuple(map(int, version.split(".")))


def candidate(mode):
    head = git("rev-parse", "HEAD")
    if git("status", "--porcelain", "--untracked-files=no"):
        raise ValueError("tracked changes in checkout")
    version, code = validate()
    tag = PREFIX + version
    ref = "refs/tags/" + tag
    refs = remote()
    if refs.get("refs/heads/main") != head:
        raise ValueError("checkout is not current remote main")
    if ref in refs and refs[ref] != head:
        raise ValueError("tag collision: bump the version; never move a tag")
    stable = [key.split(PREFIX, 1)[1] for key in refs if re.fullmatch("refs/tags/" + PREFIX + VERSION, key)]
    if any(number(v) > number(version) for v in stable):
        raise ValueError("version regression")
    older = [v for v in stable if v != version]
    if older:
        prior = max(older, key=number)
        previous = refs["refs/tags/" + PREFIX + prior]
        git("merge-base", "--is-ancestor", previous, head)
        old_version, old_code = version_code(git("show", previous + ":flutter/pubspec.yaml"))
        if old_version != prior or code <= old_code:
            raise ValueError("invalid prior version or build number regression")
    if mode == "create":
        if (os.getenv("GITHUB_REF"), os.getenv("GITHUB_SHA"), os.getenv("GITHUB_EVENT_NAME")) != ("refs/heads/main", head, "push"):
            raise ValueError("expected main push")
        if ref not in refs:
            subprocess.run(["git", "push", "origin", head + ":" + ref], check=True)
        refs = remote()
    if mode != "check" and refs.get(ref) != head:
        raise ValueError("missing or changed candidate tag")
    print(tag, head, code)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("mode", choices=["check", "create", "verify"])
    candidate(parser.parse_args().mode)
