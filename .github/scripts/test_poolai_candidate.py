import os
from pathlib import Path
import shutil
import tempfile
import unittest

import poolai_candidate as candidate


class CandidateMetadataTest(unittest.TestCase):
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
