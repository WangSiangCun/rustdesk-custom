import os
from pathlib import Path
import re
import shutil
import tempfile
import unittest

import poolai_candidate as candidate


class CandidateMetadataTest(unittest.TestCase):
    def test_macos_candidate_uses_native_matrix_runner(self):
        root = Path(__file__).resolve().parents[2]
        workflow = (root / ".github/workflows/flutter-build.yml").read_text(encoding="utf8")
        block = re.search(r"^  build-for-macOS:\n(.*?)(?=^  \S|\Z)", workflow, re.M | re.S).group(1)
        runner = re.search(r"^    runs-on: (.+)$", block, re.M).group(1)
        self.assertEqual(runner, "${{ matrix.job.os }}",
                         "Candidate releases must use the native matrix runner, not the exhausted macOS 15 override")
        matrix = block.split("    steps:\n", 1)[0]
        self.assertIn("target: aarch64-apple-darwin,", matrix)
        self.assertIn("os: macos-26,", matrix)
        self.assertIn("arch: aarch64,", matrix)

    def test_notes_are_checked_with_full_candidate_before_tag_or_dispatch(self):
        root = Path(__file__).resolve().parents[2]
        files = ["Cargo.toml", "Cargo.lock", "libs/portable/Cargo.toml",
                 "flutter/pubspec.yaml", ".github/workflows/flutter-build.yml",
                 "deploy/jenkins/notes.txt"]
        with tempfile.TemporaryDirectory() as temporary:
            for name in files:
                path = Path(temporary) / name
                path.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(root / name, path)
            previous = Path.cwd()
            os.chdir(temporary)
            try:
                version, code = candidate.validate()
                notes = Path("deploy/jenkins/notes.txt")
                for header in [f"PoolAIDesk 0.0.0（{code}）", f"PoolAIDesk {version}（0）", ""]:
                    with self.subTest(header=header):
                        notes.write_text(header, encoding="utf8")
                        with self.assertRaises(ValueError):
                            candidate.validate()
                notes.unlink()
                with self.assertRaises(FileNotFoundError):
                    candidate.validate()
            finally:
                os.chdir(previous)

    def test_apple_candidates_keep_distinct_platform_pending_groups(self):
        root = Path(__file__).resolve().parents[2]
        workflow = (root / ".github/workflows/flutter-build.yml").read_text(encoding="utf8")
        expected = ("${{ inputs.poolai-candidate && "
                    "format('poolaidesk-apple-{0}-{1}', github.ref, matrix.job.target) || "
                    "format('apple-{0}-{1}-{2}', github.run_id, github.run_attempt, matrix.job.target) }}")
        targets = {}
        for job in ["build-rustdesk-ios", "build-for-macOS"]:
            with self.subTest(job=job):
                block = re.search(rf"^  {job}:\n(.*?)(?=^  \S|\Z)", workflow, re.M | re.S).group(1)
                group = re.search(r"^      group: (.+)$", block, re.M).group(1)
                self.assertEqual(group, expected)
                self.assertIn("      cancel-in-progress: false\n", block)
                matrix = block.split("    steps:\n", 1)[0]
                targets[job] = set(re.findall(r"^\s+target:\s*([^,\s]+)", matrix, re.M))
                self.assertTrue(targets[job], "Apple matrix must declare a target")
        self.assertTrue(targets["build-rustdesk-ios"].isdisjoint(targets["build-for-macOS"]),
                        "Apple platforms must not share a candidate concurrency target")
