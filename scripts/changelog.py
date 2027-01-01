#!/usr/bin/env python3
"""Hold CHANGELOG.md to Keep a Changelog, and the version to SemVer.

  scripts/changelog.py                   the changelog and the versions
  scripts/changelog.py release 0.2.0     the same, and 0.2.0 can be released
  scripts/changelog.py pull-request REV  what a pull request changes since REV
                                         (its title in TITLE, its text in BODY)

The rules are in CONTRIBUTING.md, under "Versions" and "Changelog".
"""

import os
import re
import subprocess
import sys
from dataclasses import dataclass, field
from datetime import date
from pathlib import Path

KINDS = ["Added", "Changed", "Deprecated", "Removed", "Fixed", "Security"]
CHART = "deploy/helm/hearth/Chart.yaml"
# the packages of the kits for bots: that of Rust takes the version of Cargo.toml
KITS = ["sdk/python/pyproject.toml", "sdk/typescript/package.json"]
PROTOCOL = "crates/proto/src/lib.rs"

NUMBER = r"(?:0|[1-9]\d*)"
SUFFIX = rf"(?:{NUMBER}|\d*[a-zA-Z-][0-9a-zA-Z-]*)"
# https://semver.org, without build metadata: a tag of an image cannot hold it
SEMVER = re.compile(rf"({NUMBER})\.({NUMBER})\.({NUMBER})(?:-({SUFFIX}(?:\.{SUFFIX})*))?")
HEADING = re.compile(r"## \[([^\]]+)\] - (\d{4}-\d{2}-\d{2})(?: \[YANKED\])?")
NO_ENTRY = re.compile(r"^changelog: *none\b[^\w\n]+\w+", re.IGNORECASE | re.MULTILINE)


@dataclass
class Section:
    version: str  # "Unreleased" for the first one
    line: int
    text: list[str] = field(default_factory=list)
    kinds: list[str] = field(default_factory=list)

    @property
    def breaking(self) -> bool:
        return "Removed" in self.kinds or any(
            line.startswith("- **Breaking:**") for line in self.text
        )


def order(version: str) -> tuple:
    """Sorts versions as SemVer does: 1.0.0-rc.2 < 1.0.0-rc.10 < 1.0.0."""
    *core, suffix = SEMVER.fullmatch(version).groups()
    parts = [(0, int(p), "") if p.isdigit() else (1, 0, p) for p in (suffix or "").split(".")]
    return tuple(map(int, core)), suffix is None, parts


def parse(text: str) -> tuple[list[Section], list[str]]:
    """The sections of a changelog, and what is wrong with its form."""
    sections: list[Section] = []
    errors: list[str] = []
    links = set(re.findall(r"^\[([^\]]+)\]: https://", text, re.MULTILINE))
    lines = text.splitlines()
    if lines[:1] != ["# Changelog"]:
        errors.append("line 1: the title is `# Changelog`")

    for n, line in enumerate(lines, 1):
        if line.startswith("## "):
            heading = HEADING.fullmatch(line)
            if line == "## [Unreleased]":
                version = "Unreleased"
            elif heading and SEMVER.fullmatch(heading[1]):
                version = heading[1]
                try:
                    date.fromisoformat(heading[2])
                except ValueError:
                    errors.append(f"line {n}: {heading[2]} is not a date")
            else:
                errors.append(f"line {n}: write `## [1.2.3] - 2026-12-31`, not `{line}`")
                continue
            sections.append(Section(version, n))
        elif not sections:
            continue
        elif line.startswith("### "):
            kind = line[4:]
            if kind not in KINDS:
                errors.append(f"line {n}: `{kind}` is not one of {', '.join(KINDS)}")
            elif kind in sections[-1].kinds:
                errors.append(f"line {n}: a second `{kind}` in the same version")
            sections[-1].kinds.append(kind)
            entries = (following for following in lines[n:] if following.startswith(("#", "- ")))
            if not next(entries, "#").startswith("- "):
                errors.append(f"line {n}: `{kind}` is empty, remove it")
        else:
            if line.startswith("- ") and not sections[-1].kinds:
                errors.append(f"line {n}: put this entry under one of {', '.join(KINDS)}")
            if not re.match(r"\[[^\]]+\]: ", line):
                sections[-1].text.append(line)

    if [s.version for s in sections].count("Unreleased") != 1 or sections[0].version != "Unreleased":
        errors.append("the first section, and only it, is `## [Unreleased]`")
    released = [s for s in sections if s.version != "Unreleased"]
    for s in released:
        if not s.kinds:
            errors.append(f"line {s.line}: {s.version} has no entry")
    for s in sections if released else []:
        if s.version not in links:
            errors.append(f"line {s.line}: add the link of [{s.version}] at the end of the file")
    return sections, errors


def check_steps(released: list[Section]) -> list[str]:
    """Each version follows from the one before and from what changed since."""
    errors = []
    for i, new in enumerate(released):
        if i + 1 < len(released) and order(new.version) <= order(released[i + 1].version):
            errors.append(f"line {new.line}: {new.version} must be above {released[i + 1].version}")
            continue
        # the changes of release candidates count for the version they prepare
        since = [new]
        for old in released[i + 1 :]:
            if order(old.version)[1]:
                break
            since.append(old)
        else:
            continue  # nothing before the first version

        major, minor, patch = order(old.version)[0]
        steps = [(major, minor, patch + 1), (major, minor + 1, 0), (major + 1, 0, 0)]
        least, why = 0, "it follows"
        if any(s.breaking for s in since):
            least, why = (2 if major else 1), "something breaks after"
        elif major and any({"Added", "Deprecated"} & set(s.kinds) for s in since):
            least, why = 1, "something is added or deprecated after"
        if order(new.version)[0] not in steps[least:]:
            allowed = " or ".join(".".join(map(str, s)) for s in steps[least:])
            errors.append(
                f"line {new.line}: {new.version} should be {allowed}, since {why} {old.version}"
            )
    return errors


def check_versions(
    released: list[Section], cargo: str, chart: str, kits: dict[str, str]
) -> list[str]:
    """Cargo.toml, the Helm chart, the kits and the changelog name the same version."""
    version = re.search(r'^version = "(.*)"', cargo, re.MULTILINE)[1]
    errors = []
    if not SEMVER.fullmatch(version):
        errors.append(f"Cargo.toml: {version} is not a SemVer version")
    for key in "version", "appVersion":
        found = re.search(rf'^{key}: "?([^"\s]+)', chart, re.MULTILINE)[1]
        if found != version:
            errors.append(f"{CHART}: {key} is {found}, Cargo.toml has {version}")
    for path, text in kits.items():
        found = re.search(r'^(?:version = |  "version": )"(.*)"', text, re.MULTILINE)[1]
        if found != version:
            errors.append(f"{path} has {found}, Cargo.toml has {version}")
    if released and released[0].version != version:
        errors.append(f"Cargo.toml has {version}, the changelog's last is {released[0].version}")
    return errors


def check_pull_request(
    title: str, body: str, old: list[Section], new: list[Section], protocol_changed: bool
) -> list[str]:
    """What a user would notice is in the changelog, what breaks is marked."""
    subject = re.match(r"(\w+)(?:\([^)]*\))?(!?):", title)
    if not subject:
        return []  # the Conventional Commits check says so
    kind, breaks = subject[1], bool(subject[2])
    errors = []
    if protocol_changed and not breaks:
        errors.append(f"PROTOCOL_VERSION changes: mark the title as breaking, `{kind}!: …`")
    # what GitHub hides in a description is not an answer
    excused = NO_ENTRY.search(re.sub(r"<!--.*?-->", "", body, flags=re.DOTALL))
    noticed = kind in ("feat", "fix", "perf") or breaks
    if noticed and not excused and old and new and old[0].text == new[0].text:
        errors.append(
            "nothing new under Unreleased in CHANGELOG.md. If no user or operator would "
            "notice this change, write `Changelog: none, <why>` on a line of the description"
        )
    if breaks and len(new) > 1 and not new[0].breaking:
        errors.append("a breaking change needs a `- **Breaking:** …` entry under Unreleased")
    return errors


def protocol_version(source: str) -> str:
    return re.search(r"const PROTOCOL_VERSION: u16 = (\d+);", source)[1]


def main(args: list[str]) -> int:
    os.chdir(Path(__file__).resolve().parent.parent)

    def read(path: str) -> str:
        return Path(path).read_text(encoding="utf-8")

    sections, errors = parse(read("CHANGELOG.md"))
    released = [s for s in sections if s.version != "Unreleased"]
    kits = {path: read(path) for path in KITS}
    errors += check_steps(released)
    errors += check_versions(released, read("Cargo.toml"), read(CHART), kits)

    match args:
        case []:
            pass
        case ["release", version]:
            if not released or released[0].version != version:
                errors.append(f"CHANGELOG.md: the last version is not {version}")
        case ["pull-request", rev]:

            def before(path: str) -> str:
                show = ["git", "show", f"{rev}:{path}"]
                return subprocess.run(show, check=True, capture_output=True, encoding="utf-8").stdout

            errors += check_pull_request(
                os.environ["TITLE"],
                os.environ.get("BODY", "").replace("\r\n", "\n"),
                parse(before("CHANGELOG.md"))[0],
                sections,
                protocol_version(before(PROTOCOL)) != protocol_version(read(PROTOCOL)),
            )
        case _:
            print(__doc__, file=sys.stderr)
            return 2

    for error in errors:
        print(f"::error::{error}" if "GITHUB_ACTIONS" in os.environ else error)
    return bool(errors)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
