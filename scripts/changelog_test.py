#!/usr/bin/env python3
"""Tests of changelog.py: scripts/changelog_test.py"""

import unittest

from changelog import check_pull_request, check_steps, check_versions, order, parse

ENTRY = "- Something."


def changelog(*versions: tuple[str, str], unreleased: str = "") -> str:
    """A changelog with these (version, content) sections, newest first."""
    text = f"# Changelog\n\n## [Unreleased]\n\n{unreleased}\n"
    for version, content in versions:
        text += f"\n## [{version}] - 2027-01-31\n\n{content}\n"
    names = ["Unreleased", *(v for v, _ in versions)]
    return text + "\n" + "\n".join(f"[{n}]: https://example.org/{n}" for n in names) + "\n"


def steps(*versions: tuple[str, str]) -> list[str]:
    sections, errors = parse(changelog(*versions))
    assert not errors, errors
    return check_steps(sections[1:])


ADDED = f"### Added\n\n{ENTRY}"
FIXED = f"### Fixed\n\n{ENTRY}"
REMOVED = f"### Removed\n\n{ENTRY}"
BREAKING = "### Changed\n\n- **Breaking:** something."


class Form(unittest.TestCase):
    def wrong(self, text: str, message: str):
        errors = parse(text)[1]
        self.assertEqual(len(errors), 1, errors)
        self.assertIn(message, errors[0])

    def test_accepts_the_format(self):
        text = changelog(("0.2.0", FIXED), ("0.1.0", f"{ADDED}\n\n{FIXED}"), unreleased=ADDED)
        self.assertEqual(parse(text)[1], [])
        self.assertEqual(parse(text.replace("01-31\n", "01-31 [YANKED]\n"))[1], [])

    def test_needs_no_link_before_the_first_version(self):
        self.assertEqual(parse("# Changelog\n\n## [Unreleased]\n")[1], [])

    def test_refuses_what_is_not_the_format(self):
        good = changelog(("0.1.0", ADDED))
        self.wrong(good.replace("# Changelog\n", "# Changes\n", 1), "title")
        self.wrong(good.replace("2027-01-31", "2027-02-31"), "not a date")
        self.wrong(good.replace("Added", "New"), "not one of")
        self.wrong(good.replace(ENTRY, f"{ENTRY}\n\n{ADDED}"), "second `Added`")
        self.wrong(good.replace(ENTRY, f"{ENTRY}\n\n### Fixed"), "empty")
        self.wrong(good.replace(ADDED, ""), "no entry")
        self.wrong(good.replace("[0.1.0]: ", "0.1.0: "), "link")
        self.wrong(changelog(unreleased=ENTRY), "under one of")

    def test_refuses_other_headings(self):
        for heading in "## 0.1.0", "## [0.1.0]", "## [0.1] - 2027-01-31", "## [01.0.0] - 2027-01-31":
            text = f"# Changelog\n\n## [Unreleased]\n\n{heading}\n"
            self.wrong(text, "write `## [1.2.3]")

    def test_wants_unreleased_first(self):
        text = changelog(("0.1.0", ADDED)).replace("## [Unreleased]\n", "")
        self.wrong(text, "Unreleased")


class Steps(unittest.TestCase):
    def test_orders_versions_as_semver_does(self):
        versions = "1.0.0-1 1.0.0-alpha 1.0.0-alpha.1 1.0.0-rc.2 1.0.0-rc.10 1.0.0 1.0.1 1.10.0".split()
        self.assertEqual(sorted(reversed(versions), key=order), versions)

    def test_takes_the_step_that_the_changes_ask_for(self):
        for old, new, changes, right in [
            ("1.2.3", "1.2.4", FIXED, True),
            ("1.2.3", "1.3.0", FIXED, True),
            ("1.2.3", "1.2.4", ADDED, False),
            ("1.2.3", "1.3.0", ADDED, True),
            ("1.2.3", "1.3.0", BREAKING, False),
            ("1.2.3", "1.3.0", REMOVED, False),
            ("1.2.3", "2.0.0", BREAKING, True),
            ("1.2.3", "1.2.5", FIXED, False),
            ("1.2.3", "1.3.1", ADDED, False),
            # before 1.0.0, what breaks moves the second number
            ("0.2.3", "0.2.4", ADDED, True),
            ("0.2.3", "0.2.4", BREAKING, False),
            ("0.2.3", "0.3.0", BREAKING, True),
            ("0.2.3", "1.0.0", BREAKING, True),
        ]:
            with self.subTest(old=old, new=new, changes=changes):
                self.assertEqual(not steps((new, changes), (old, ADDED)), right)

    def test_counts_the_changes_of_release_candidates(self):
        candidate = ("1.1.0-rc.1", BREAKING)
        self.assertEqual(len(steps(("1.1.0", FIXED), candidate, ("1.0.0", ADDED))), 2)
        candidate = ("2.0.0-rc.1", BREAKING)
        self.assertEqual(steps(("2.0.0", FIXED), candidate, ("1.0.0", ADDED)), [])

    def test_wants_the_newest_first(self):
        self.assertIn("above", steps(("0.1.0", ADDED), ("0.2.0", ADDED))[0])
        self.assertIn("above", steps(("0.1.0", ADDED), ("0.1.0", ADDED))[0])


class Versions(unittest.TestCase):
    def check(self, cargo: str, chart: str, app: str, *released: str, kit: str = "") -> int:
        sections = parse(changelog(*((v, ADDED) for v in released)))[0][1:]
        chart = f'version: {chart}\nappVersion: "{app}"\n'
        kits = {
            "python": f'[project]\nversion = "{kit or cargo}"\n',
            "typescript": f'{{\n  "version": "{kit or cargo}",\n}}\n',
        }
        return len(check_versions(sections, f'[package]\nversion = "{cargo}"\n', chart, kits))

    def test_are_the_same_everywhere(self):
        self.assertEqual(self.check("0.1.0", "0.1.0", "0.1.0"), 0)
        self.assertEqual(self.check("0.2.0", "0.2.0", "0.2.0", "0.2.0", "0.1.0"), 0)
        self.assertEqual(self.check("0.2.0", "0.1.0", "0.2.0"), 1)
        self.assertEqual(self.check("0.2.0", "0.2.0", "0.1.0"), 1)
        self.assertEqual(self.check("0.2.0", "0.2.0", "0.2.0", "0.1.0"), 1)
        self.assertEqual(self.check("0.2", "0.2", "0.2"), 1)
        self.assertEqual(self.check("0.2.0", "0.2.0", "0.2.0", kit="0.1.0"), 2)


class PullRequests(unittest.TestCase):
    OLD = parse(changelog(("0.1.0", ADDED)))[0]
    NEW = parse(changelog(("0.1.0", ADDED), unreleased=ADDED))[0]
    BREAKS = parse(changelog(("0.1.0", ADDED), unreleased=BREAKING))[0]

    def check(self, title: str, new=OLD, body: str = "", protocol: bool = False) -> int:
        return len(check_pull_request(title, body, self.OLD, new, protocol))

    def test_say_what_a_user_would_notice(self):
        for title in "feat: a", "fix(app): a", "perf: a":
            self.assertEqual(self.check(title), 1)
            self.assertEqual(self.check(title, self.NEW), 0)
        self.assertEqual(self.check("ci: a"), 0)
        self.assertEqual(self.check("build(deps): Bump a from 1 to 2"), 0)

    def test_an_entry_in_a_released_version_does_not_count(self):
        late = parse(changelog(("0.1.0", f"{ADDED}\n- Late.")))[0]
        self.assertEqual(self.check("feat: a", late), 1)

    def test_can_say_why_there_is_no_entry(self):
        self.assertEqual(self.check("fix: a", body="Text.\n\nChangelog: none, tests only"), 0)
        self.assertEqual(self.check("fix: a", body="Changelog: none"), 1)
        self.assertEqual(self.check("fix: a", body="<!--\nChangelog: none, why\n-->"), 1)
        self.assertEqual(self.check("fix: a", body="Changelog: none\nNext line"), 1)
        # what breaks is always written
        self.assertEqual(self.check("fix!: a", body="Changelog: none, tests only"), 1)

    def test_mark_what_breaks(self):
        self.assertEqual(self.check("feat!: a", self.NEW), 1)
        self.assertEqual(self.check("feat!: a", self.BREAKS), 0)
        self.assertEqual(self.check("refactor(relay)!: a", self.BREAKS), 0)
        self.assertEqual(self.check("feat: a", self.BREAKS, protocol=True), 1)
        self.assertEqual(self.check("feat!: a", self.BREAKS, protocol=True), 0)

    def test_nothing_breaks_before_the_first_version(self):
        old, new = parse(changelog())[0], parse(changelog(unreleased=ADDED))[0]
        self.assertEqual(check_pull_request("feat!: a", "", old, new, True), [])


if __name__ == "__main__":
    unittest.main()
