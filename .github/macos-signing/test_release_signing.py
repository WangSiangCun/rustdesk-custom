import base64
import binascii
import importlib.util
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location('release_signer', Path(__file__).with_name('sign-release.py'))
SIGNER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(SIGNER)


class ReleaseSigningTest(unittest.TestCase):
    def exercise(self, fail=False, encoded=None):
        calls, paths = [], []
        def execute(args, **kwargs):
            args = list(map(str, args))
            calls.append(args)
            self.assertNotIn('POOLAIDESK_MAC_SIGNING_P12', os.environ)
            self.assertNotIn('POOLAIDESK_MAC_SIGNING_PASSWORD', os.environ)
            if '--p12' in args:
                p12 = Path(args[args.index('--p12') + 1])
                password = Path(args[args.index('--p12-password-file') + 1])
                paths.extend([p12, password])
                self.assertEqual(p12.read_bytes(), b'fixture')
                self.assertEqual(password.read_text(), 'fixture-password')
                self.assertEqual(p12.parent, password.parent)
                if fail:
                    raise subprocess.CalledProcessError(1, ['fixture-signer'])
            return subprocess.CompletedProcess(args, 0)
        env = {'POOLAIDESK_MAC_SIGNING_P12': encoded or base64.b64encode(b'fixture').decode(),
               'POOLAIDESK_MAC_SIGNING_PASSWORD': 'fixture-password'}
        with tempfile.TemporaryDirectory() as folder:
            app = Path(folder) / 'Fixture.app'
            app.mkdir()
            with (patch.dict(os.environ, env, clear=True),
                  patch.object(sys, 'argv', ['sign-release.py', str(app)]),
                  patch.object(SIGNER.subprocess, 'run', side_effect=execute)):
                try:
                    SIGNER.main()
                    error = None
                except (subprocess.CalledProcessError, binascii.Error) as caught:
                    error = caught
        self.assertTrue(all(not p.exists() for p in paths))
        self.assertFalse(any('/usr/bin/security' in c for c in calls))
        return calls, error

    def test_memory_signer_receives_private_files_not_environment(self):
        calls, error = self.exercise()
        self.assertIsNone(error)
        self.assertEqual(len(calls), 2)
        self.assertIn('--p12-password-file', calls[0])
        self.assertIn('verify', calls[1])

    def test_failed_signing_removes_private_files_and_skips_promotion(self):
        calls, error = self.exercise(fail=True)
        self.assertIsInstance(error, subprocess.CalledProcessError)
        self.assertEqual(len(calls), 1)

    def test_invalid_secret_encoding_never_reaches_signer(self):
        calls, error = self.exercise(encoded='not-base64!')
        self.assertIsInstance(error, binascii.Error)
        self.assertEqual(calls, [])


if __name__ == '__main__':
    unittest.main()
