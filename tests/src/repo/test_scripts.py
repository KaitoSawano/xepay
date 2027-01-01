# Copyright (c) 2026 Aldianokto
# Distributed under the Apache License, see the accompanying
# file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

"""Tests of scripts/src/bump-version.py and scripts/src/release.sh.

Both scripts are run on a small copy of the repository in a temporary folder, with fake binaries, so
nothing in the real tree is touched and nothing is built. The release script is also run for every
platform and its archives are opened and compared byte for byte.
"""

import re
import hashlib
import importlib.util
import io
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile
from contextlib import redirect_stderr, redirect_stdout
from datetime import date
from pathlib import Path

from tests.src.repo.common import BIN_NAMES, RELEASE_ARCHIVES, ROOT, exists, read

SCRIPTS = ROOT / "scripts" / "src"


def load_bump():
    spec = importlib.util.spec_from_file_location("xepay_bump_version", SCRIPTS / "bump-version.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


bump = load_bump()


def make_tree(dest, with_scripts=False):
    """Copy the files that the version rules look at (and the release notes) into `dest`."""
    paths = {rule.path for rule in bump.RULES}
    for rel_path in sorted(paths):
        source = ROOT / rel_path
        if source.exists():
            target = dest / rel_path
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(source, target)
    notes = dest / "docs" / "release-history"
    notes.mkdir(parents=True, exist_ok=True)
    for note in (ROOT / "docs" / "release-history").glob("release-v*.md"):
        shutil.copy2(note, notes / note.name)
    for name in ("README.md", "LICENSE"):
        shutil.copy2(ROOT / name, dest / name)
    if with_scripts:
        shutil.copytree(SCRIPTS, dest / "scripts" / "src", ignore=shutil.ignore_patterns("__pycache__"))
    return dest


def snapshot(root):
    """Every file under `root`: relative path -> bytes."""
    return {p.relative_to(root).as_posix(): p.read_bytes() for p in sorted(root.rglob("*")) if p.is_file()}


def quiet(function, *args, **kwargs):
    """Run a function with its output hidden; returns (result, stdout, stderr)."""
    out, err = io.StringIO(), io.StringIO()
    with redirect_stdout(out), redirect_stderr(err):
        result = function(*args, **kwargs)
    return result, out.getvalue(), err.getvalue()


def without_man_month(text):
    """The bump script stamps the current month in the .TH line of the manual pages, so a test
    that runs in another month than the one in the files must not compare it."""
    return re.sub(r'(\.TH \S+ \d+ )"[A-Za-z]+ \d{4}"', r'\1"MONTH"', text)


class BumpVersionTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.root = make_tree(Path(self._tmp.name))
        self.old = bump.current_version(self.root)

    def run_main(self, *args):
        code, out, err = quiet(bump.main, list(args) + ["--root", str(self.root)])
        return code, out, err

    # --- the real repository ---------------------------------------------------------------

    def test_the_repository_has_one_version_everywhere(self):
        self.assertEqual(bump.problems(ROOT), [])

    def test_every_rule_finds_its_place(self):
        for rule, versions in bump.find_versions(ROOT):
            if rule.count:
                self.assertEqual(len(versions), rule.count, "%s / %s" % (rule.path, rule.pattern.pattern))

    def test_rules_cover_the_places_that_the_version_test_checks(self):
        paths = {rule.path for rule in bump.RULES}
        for needed in ("Cargo.toml", "crypto/Cargo.toml", "core/Cargo.toml", "Cargo.lock",
                       "version/version.rs", "p2p/src/wire/message.rs",
                       "docs/SPECIFICATION.md", "AGENTS.md", "packaging/src/rpm/xepay.spec",
                       "packaging/src/homebrew/xepay.rb", "packaging/src/scoop/xepay.json",
                       "packaging/src/winget/XepayProject.Xepay.yaml",
                       "packaging/src/winget/XepayProject.Xepay.installer.yaml",
                       "packaging/src/winget/XepayProject.Xepay.locale.en-US.yaml"):
            self.assertIn(needed, paths)

    # --- changing the version ------------------------------------------------------------

    def test_bump_changes_every_place(self):
        code, out, err = self.run_main("9.9.9")
        self.assertEqual(code, 0, err)
        self.assertEqual(bump.problems(self.root), [])
        self.assertEqual(bump.current_version(self.root), "9.9.9")
        self.assertIn('pub const VERSION: &str = "9.9.9";', (self.root / "version/version.rs").read_text())
        self.assertIn("/xepay:9.9.9/", (self.root / "p2p/src/wire/message.rs").read_text())
        self.assertIn("Version:        9.9.9", (self.root / "packaging/src/rpm/xepay.spec").read_text())
        self.assertIn("download/v9.9.9/", (self.root / "packaging/src/scoop/xepay.json").read_text())

    def test_bump_makes_the_repository_tests_pass_for_the_new_version(self):
        """The same consistency that tests/src/repo/test_versions.py demands."""
        self.run_main("9.9.9")
        for rule, versions in bump.find_versions(self.root):
            self.assertTrue(all(v == "9.9.9" for v in versions), rule.path)
        self.assertTrue((self.root / "docs/release-history/release-v9.9.9.md").exists())

    def test_dependency_versions_are_never_touched(self):
        lock = self.root / "Cargo.lock"
        extra = ('\n[[package]]\nname = "xepay-other"\nversion = "%s"\n'
                 '\n[[package]]\nname = "serde"\nversion = "%s"\n') % (self.old, self.old)
        lock.write_text(lock.read_text() + extra)
        before = lock.read_text()
        self.run_main("9.9.9")
        after = lock.read_text()
        self.assertIn('name = "xepay-other"\nversion = "%s"' % self.old, after)
        self.assertIn('name = "serde"\nversion = "%s"' % self.old, after)
        changed = [(a, b) for a, b in zip(before.splitlines(), after.splitlines()) if a != b]
        self.assertEqual(len(changed), 3, "exactly the three XEPAY crates change in Cargo.lock")

    def test_only_the_version_changes_in_each_file(self):
        before = snapshot(self.root)
        self.run_main("9.9.9")
        after = snapshot(self.root)
        for name, data in before.items():
            old_lines = without_man_month(data.decode()).splitlines()
            new_lines = without_man_month(after[name].decode()).splitlines()
            if name == "packaging/src/rpm/xepay.spec":
                # the changelog entry adds three lines (entry, text, empty line)
                self.assertEqual(len(new_lines), len(old_lines) + 3, name)
                continue
            self.assertEqual(len(old_lines), len(new_lines), name)
            for a, b in zip(old_lines, new_lines):
                if a != b:
                    self.assertEqual(a.replace(self.old, "9.9.9"), b, "%s: more than the version changed" % name)

    def test_round_trip_restores_every_file_except_the_new_notes(self):
        before = snapshot(self.root)
        self.assertEqual(self.run_main("9.9.9")[0], 0)
        self.assertEqual(self.run_main(self.old, "--allow-downgrade")[0], 0)
        after = snapshot(self.root)
        for name, data in before.items():
            if name == "packaging/src/rpm/xepay.spec":
                # Only the changelog entry of the version that was set and left again remains.
                added = after[name].decode().replace("%changelog\n", "%changelog\n@@", 1)
                start = added.index("@@")
                end = added.index("\n\n", start) + 2
                self.assertEqual((added[:start] + added[end:]).replace("@@", ""), data.decode(), name)
                continue
            if name.startswith("man/"):
                self.assertEqual(
                    without_man_month(after[name].decode()), without_man_month(data.decode()), name
                )
                continue
            self.assertEqual(after[name], data, name)
        self.assertEqual(set(after) - set(before), {"docs/release-history/release-v9.9.9.md"})

    def test_dry_run_writes_nothing(self):
        before = snapshot(self.root)
        code, out, err = self.run_main("9.9.9", "--dry-run")
        self.assertEqual(code, 0, err)
        self.assertIn("dry run", out)
        self.assertEqual(snapshot(self.root), before)

    def test_release_note_is_created_from_the_template(self):
        self.run_main("9.9.9")
        note = (self.root / "docs/release-history/release-v9.9.9.md").read_text()
        self.assertEqual(note.splitlines()[0], "# XEPAY CHAIN Release History - v9.9.9")
        self.assertIn("TODO", note, "the template must be visibly unfinished")
        self.assertIn("/xepay:9.9.9/", note)
        self.assertIn("no consensus change", note.lower())
        self.assertIn("as in %s" % self.old, note)

    def test_existing_release_note_is_not_overwritten(self):
        note = self.root / "docs/release-history/release-v9.9.9.md"
        note.write_text("# XEPAY CHAIN Release History - v9.9.9\n\nWritten by hand.\n")
        self.run_main("9.9.9")
        self.assertIn("Written by hand.", note.read_text())

    def test_no_release_note_option(self):
        self.run_main("9.9.9", "--no-release-note")
        self.assertFalse((self.root / "docs/release-history/release-v9.9.9.md").exists())

    # --- refusing ----------------------------------------------------------------------------

    def assert_refused(self, *args):
        before = snapshot(self.root)
        code, out, err = self.run_main(*args)
        self.assertNotEqual(code, 0, "accepted: %s" % (args,))
        self.assertEqual(snapshot(self.root), before, "files changed although the call was refused")
        return err

    def test_bad_versions_are_refused(self):
        for bad in ("1.2", "v1.2.3", "1.2.3-rc1", "01.2.3", "1.2.3.4", "a.b.c", "1.2.x", " 1.2.3", "1.2.3 "):
            self.assert_refused(bad)

    def test_same_version_is_refused(self):
        self.assertIn("already", self.assert_refused(self.old))

    def test_lower_version_is_refused_without_the_flag(self):
        self.assertIn("lower", self.assert_refused("0.0.1"))
        self.assertEqual(self.run_main("0.0.1", "--allow-downgrade")[0], 0)

    def test_numeric_comparison_not_text_comparison(self):
        """0.10.0 is higher than 0.9.0 (as text it would be lower)."""
        self.assertEqual(self.run_main("0.9.0", "--allow-downgrade")[0], 0)
        self.assertEqual(self.run_main("0.10.0")[0], 0)
        self.assertEqual(bump.current_version(self.root), "0.10.0")

    def test_inconsistent_tree_is_refused_and_reported(self):
        path = self.root / "version/version.rs"
        path.write_text(path.read_text().replace('"%s"' % self.old, '"0.0.5"', 1))
        err = self.assert_refused("9.9.9")
        self.assertIn("version/version.rs", err)
        code, out, err = self.run_main("--check")
        self.assertEqual(code, 1)
        self.assertIn("version/version.rs", err)

    def test_missing_file_is_refused(self):
        (self.root / "AGENTS.md").unlink()
        self.assertIn("AGENTS.md", self.assert_refused("9.9.9"))

    def test_place_that_cannot_be_found_is_refused(self):
        path = self.root / "docs/SPECIFICATION.md"
        path.write_text(path.read_text().replace("| Software version |", "| Version |"))
        self.assert_refused("9.9.9")

    def test_nothing_is_written_when_the_final_check_fails_and_files_are_restored(self):
        before = snapshot(self.root)
        original = bump.problems
        calls = []

        def failing(root, expected=None, texts=None):
            calls.append(1)
            if len(calls) == 3:  # the check after writing
                return ["simulated failure"]
            return original(root, expected, texts)

        bump.problems = failing
        try:
            with self.assertRaises(bump.BumpError):
                quiet(bump.bump, self.root, "9.9.9")
        finally:
            bump.problems = original
        self.assertEqual(len(calls), 3)
        self.assertEqual(snapshot(self.root), before)

    def test_check_command(self):
        code, out, err = self.run_main("--check")
        self.assertEqual(code, 0, err)
        self.assertIn(self.old, out)

    def test_check_takes_no_version(self):
        with self.assertRaises(SystemExit) as raised:
            quiet(bump.main, ["--check", "1.2.3", "--root", str(self.root)])
        self.assertEqual(raised.exception.code, 2)

    def test_version_is_required(self):
        with self.assertRaises(SystemExit) as raised:
            quiet(bump.main, ["--root", str(self.root)])
        self.assertEqual(raised.exception.code, 2)

    # --- the rpm changelog ----------------------------------------------------------------

    def test_rpm_changelog_entry_copies_the_maintainer_and_is_not_duplicated(self):
        text = (self.root / "packaging/src/rpm/xepay.spec").read_text()
        updated = bump.rpm_changelog_entry(text, "9.9.9", date(2026, 12, 9))
        self.assertIn("* Wed Dec 09 2026 ", updated)
        self.assertIn(" - 9.9.9-1\n- Package release 9.9.9\n", updated)
        who = [l for l in text.splitlines() if l.startswith("* ")][0].split(" ", 5)[5].rsplit(" - ", 1)[0]
        self.assertIn(who, updated.split(" - 9.9.9-1")[0].splitlines()[-1])
        self.assertEqual(bump.rpm_changelog_entry(updated, "9.9.9", date(2027, 1, 1)), updated)
        # The new entry is the first one, as rpm expects (newest first).
        entries = [l for l in updated.splitlines() if l.startswith("* ")]
        self.assertIn("9.9.9-1", entries[0])

    def test_rpm_weekday_names_do_not_depend_on_the_locale(self):
        text = "%changelog\n* Mon Jan 01 2024 A B <a@b.c> - 0.0.1-1\n- x\n"
        for day, name in ((date(2026, 12, 7), "Mon"), (date(2026, 12, 13), "Sun"), (date(2026, 1, 1), "Thu")):
            self.assertIn("* %s " % name, bump.rpm_changelog_entry(text, "0.0.2", day).splitlines()[1])


class CommandLineTests(unittest.TestCase):
    def test_script_runs_as_a_program(self):
        result = subprocess.run([sys.executable, str(SCRIPTS / "bump-version.py"), "--check"],
                                capture_output=True, text=True, cwd=str(ROOT))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("is the same in all", result.stdout)

    def test_script_without_arguments_exits_with_2(self):
        result = subprocess.run([sys.executable, str(SCRIPTS / "bump-version.py")],
                                capture_output=True, text=True, cwd=str(ROOT))
        self.assertEqual(result.returncode, 2)


def have_release_tools():
    if os.name == "nt" or shutil.which("bash") is None:
        return False
    for tool in ("tar", "gzip", "zip"):
        if shutil.which(tool) is None:
            return False
    try:
        out = subprocess.run(["tar", "--version"], capture_output=True, text=True).stdout
    except OSError:
        return False
    return "GNU" in out


@unittest.skipUnless(have_release_tools(), "needs bash, GNU tar, gzip and zip (not available here)")
class ReleaseScriptTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.tree = make_tree(Path(self._tmp.name) / "repo", with_scripts=True)
        self.bins = Path(self._tmp.name) / "bin"
        self.bins.mkdir()
        for name in BIN_NAMES:
            for ext in ("", ".exe"):
                (self.bins / (name + ext)).write_text("#!/bin/sh\necho %s\n" % name)
        self.out = Path(self._tmp.name) / "out"
        self.version = bump.current_version(self.tree)
        # The real release note has no TODO, which is what the script demands.
        self.assertNotIn("TODO", (self.tree / ("docs/release-history/release-v%s.md" % self.version)).read_text())

    def release(self, *args, env=None):
        full_env = dict(os.environ)
        full_env.update(env or {})
        return subprocess.run(["bash", str(self.tree / "scripts/src/release.sh")] + list(args),
                              capture_output=True, text=True, env=full_env)

    def build(self, platform, out=None, **kwargs):
        result = self.release(platform, "--bin-dir", str(self.bins), "--out", str(out or self.out), **kwargs)
        self.assertEqual(result.returncode, 0, result.stderr)
        return result

    # --- results ---------------------------------------------------------------------------

    def test_every_platform_makes_the_archive_with_the_workflow_name(self):
        for archive in RELEASE_ARCHIVES:
            platform = archive[len("xepay-"):].replace(".tar.gz", "").replace(".zip", "")
            self.build(platform)
            self.assertTrue((self.out / archive).is_file(), archive)
            self.assertTrue((self.out / (archive + ".sha256")).is_file(), archive + ".sha256")

    def test_checksum_file_is_in_sha256sum_format_and_correct(self):
        self.build("linux-x64")
        line = (self.out / "xepay-linux-x64.tar.gz.sha256").read_text()
        digest, name = line.rstrip("\n").split("  ")
        self.assertEqual(name, "xepay-linux-x64.tar.gz", "the file name must not contain a path")
        self.assertEqual(digest, hashlib.sha256((self.out / name).read_bytes()).hexdigest())
        self.assertEqual(len(digest), 64)

    def test_tar_layout_is_flat_with_the_four_binaries(self):
        self.build("linux-arm64")
        with tarfile.open(self.out / "xepay-linux-arm64.tar.gz") as tar:
            members = {m.name.lstrip("./"): m for m in tar.getmembers() if m.name not in (".", "./")}
        self.assertEqual(set(members), set(BIN_NAMES) | {"README.md", "LICENSE"})
        for name in BIN_NAMES:
            self.assertEqual(members[name].mode & 0o777, 0o755, name)
        for name in ("README.md", "LICENSE"):
            self.assertEqual(members[name].mode & 0o777, 0o644, name)
        for member in members.values():
            self.assertEqual((member.uid, member.gid), (0, 0))
            self.assertEqual(member.uname + member.gname, "")
            self.assertEqual(member.mtime, 1767225600)

    def test_zip_layout_is_flat_with_exe_files(self):
        self.build("windows-x64")
        with zipfile.ZipFile(self.out / "xepay-windows-x64.zip") as z:
            self.assertEqual(sorted(z.namelist()), sorted([n + ".exe" for n in BIN_NAMES] + ["README.md", "LICENSE"]))
            self.assertIsNone(z.testzip())

    def test_archive_content_is_the_binaries_that_were_given(self):
        (self.bins / "xepayd").write_text("#!/bin/sh\necho special daemon\n")
        self.build("linux-x64")
        with tarfile.open(self.out / "xepay-linux-x64.tar.gz") as tar:
            self.assertIn(b"special daemon", tar.extractfile("./xepayd").read())

    def test_archives_are_reproducible(self):
        for platform in ("linux-x64", "windows-x64"):
            first, second = self.out / "one", self.out / "two"
            self.build(platform, out=first)
            self.build(platform, out=second, env={"TZ": "Pacific/Auckland"})
            name = "xepay-%s.%s" % (platform, "zip" if platform.startswith("windows") else "tar.gz")
            self.assertEqual((first / name).read_bytes(), (second / name).read_bytes(), name)

    def test_different_binaries_give_a_different_archive(self):
        self.build("linux-x64", out=self.out / "one")
        (self.bins / "xepay").write_text("#!/bin/sh\necho changed\n")
        self.build("linux-x64", out=self.out / "two")
        self.assertNotEqual((self.out / "one/xepay-linux-x64.tar.gz").read_bytes(),
                            (self.out / "two/xepay-linux-x64.tar.gz").read_bytes())

    def test_source_date_epoch_is_used(self):
        self.build("linux-x64", env={"SOURCE_DATE_EPOCH": "1700000000"})
        with tarfile.open(self.out / "xepay-linux-x64.tar.gz") as tar:
            self.assertEqual({m.mtime for m in tar.getmembers()}, {1700000000})

    def test_old_archive_is_replaced(self):
        self.out.mkdir()
        (self.out / "xepay-linux-x64.tar.gz").write_bytes(b"old")
        (self.out / "xepay-linux-x64.tar.gz.sha256").write_text("old")
        self.build("linux-x64")
        self.assertNotEqual((self.out / "xepay-linux-x64.tar.gz").read_bytes(), b"old")

    def test_relative_paths_are_relative_to_the_repository(self):
        (self.tree / "target/release").mkdir(parents=True)
        for name in BIN_NAMES:
            shutil.copy2(self.bins / name, self.tree / "target/release" / name)
        result = subprocess.run(["bash", str(self.tree / "scripts/src/release.sh"), "linux-x64"],
                                capture_output=True, text=True, cwd=str(self._tmp.name))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((self.tree / "dist/xepay-linux-x64.tar.gz").is_file())

    # --- refusing ----------------------------------------------------------------------------

    def assert_fails(self, *args, text=None, env=None):
        result = self.release(*args, env=env)
        self.assertNotEqual(result.returncode, 0, "accepted: %s" % (args,))
        if text:
            self.assertIn(text, result.stderr)
        self.assertEqual(list(self.out.glob("xepay-*")) if self.out.exists() else [], [], "an archive was left behind")
        return result

    def test_no_arguments_prints_usage(self):
        result = self.release()
        self.assertEqual(result.returncode, 2)
        self.assertIn("usage", result.stderr)

    def test_unknown_platform_and_options(self):
        self.assert_fails("freebsd-x64", "--bin-dir", str(self.bins), "--out", str(self.out), text="unknown platform")
        self.assert_fails("linux-x64", "--nonsense", text="unknown option")
        self.assert_fails("linux-x64", "macos-x64")
        self.assert_fails("linux-x64", "--bin-dir")

    def test_missing_binaries_are_named(self):
        (self.bins / "xepay-miner").unlink()
        self.assert_fails("linux-x64", "--bin-dir", str(self.bins), "--out", str(self.out), text="xepay-miner")

    def test_windows_needs_the_exe_files(self):
        (self.bins / "xepayd.exe").unlink()
        self.assert_fails("windows-x64", "--bin-dir", str(self.bins), "--out", str(self.out), text="xepayd.exe")

    def test_bad_source_date_epoch(self):
        self.assert_fails("linux-x64", "--bin-dir", str(self.bins), "--out", str(self.out),
                          env={"SOURCE_DATE_EPOCH": "yesterday"}, text="SOURCE_DATE_EPOCH")

    def test_release_note_with_a_todo_is_refused(self):
        note = self.tree / ("docs/release-history/release-v%s.md" % self.version)
        note.write_text(note.read_text() + "\n- TODO\n")
        self.assert_fails("linux-x64", "--bin-dir", str(self.bins), "--out", str(self.out), text="TODO")
        ok = self.release("linux-x64", "--bin-dir", str(self.bins), "--out", str(self.out), "--skip-checks")
        self.assertEqual(ok.returncode, 0, ok.stderr)

    def test_missing_release_note_is_refused(self):
        (self.tree / ("docs/release-history/release-v%s.md" % self.version)).unlink()
        self.assert_fails("linux-x64", "--bin-dir", str(self.bins), "--out", str(self.out), text="release note missing")

    def test_inconsistent_version_is_refused(self):
        path = self.tree / "version/version.rs"
        path.write_text(path.read_text().replace('"%s"' % self.version, '"0.0.5"', 1))
        self.assert_fails("linux-x64", "--bin-dir", str(self.bins), "--out", str(self.out), text="not the same")
        ok = self.release("linux-x64", "--bin-dir", str(self.bins), "--out", str(self.out), "--skip-checks")
        self.assertEqual(ok.returncode, 0, ok.stderr)


class ScriptHygieneTests(unittest.TestCase):
    PYTHON_SCRIPTS = ["scripts/src/bump-version.py", "test-vectors/src/generate.py"]

    def test_python_scripts_compile(self):
        for rel_path in self.PYTHON_SCRIPTS:
            source = read(rel_path)
            compile(source, rel_path, "exec")

    @unittest.skipIf(os.name == "nt", "the executable bit does not exist on Windows")
    def test_scripts_are_executable_and_have_a_shebang(self):
        for rel_path in self.PYTHON_SCRIPTS + ["scripts/src/release.sh"]:
            self.assertTrue(os.access(ROOT / rel_path, os.X_OK), "%s is not executable" % rel_path)
            self.assertTrue(read(rel_path).startswith("#!"), "%s has no shebang" % rel_path)

    def test_release_script_platforms_match_the_archive_names(self):
        text = read("scripts/src/release.sh")
        for archive in RELEASE_ARCHIVES:
            platform = archive[len("xepay-"):].replace(".tar.gz", "").replace(".zip", "")
            self.assertIn(platform, text, "platform %s is missing in release.sh" % platform)

    def test_release_script_and_workflow_agree_if_the_workflow_is_present(self):
        if not exists(".github/workflows/release.yml"):
            self.skipTest(".github is not part of this checkout")
        workflow = read(".github/workflows/release.yml")
        for archive in RELEASE_ARCHIVES:
            self.assertIn(archive, workflow)
        for name in BIN_NAMES:
            self.assertIn(name, workflow)

    def test_scripts_do_not_run_cargo_or_git(self):
        for rel_path in ("scripts/src/release.sh", "scripts/src/bump-version.py"):
            for number, line in enumerate(read(rel_path).splitlines(), 1):
                stripped = line.strip()
                if stripped.startswith("#") or stripped.startswith(("echo", "fail", "print", '"')):
                    continue
                self.assertNotRegex(stripped, r"^(cargo|git)\s", "%s:%d runs cargo or git" % (rel_path, number))
                self.assertNotIn("subprocess", stripped, "%s:%d starts a program" % (rel_path, number))


if __name__ == "__main__":
    unittest.main()
