import base64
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
    def exercise(self, hosted=True, fail_sign=False, trust=None):
        calls = []
        def execute(args, **kwargs):
            args = list(map(str, args))
            calls.append(args)
            if 'import' in args and str(SIGNER.signer) in args:
                kc = Path(args[args.index('--keychain') + 1])
                Path(str(kc) + '.poolai-owned').touch()
            if fail_sign and str(SIGNER.app_signer) in args:
                raise subprocess.CalledProcessError(1, ['codesign'])
            return subprocess.CompletedProcess(args, 0)
        env = {'POOLAIDESK_MAC_SIGNING_P12': base64.b64encode(b'fixture').decode(),
               'POOLAIDESK_MAC_SIGNING_PASSWORD': 'fixture',
               'GITHUB_ACTIONS': 'true' if hosted else 'false',
               'RUNNER_ENVIRONMENT': 'github-hosted', 'RUNNER_OS': 'macOS',
               'GITHUB_REPOSITORY': 'WangSiangCun/rustdesk-custom'}
        with tempfile.TemporaryDirectory() as folder:
            app = Path(folder) / 'Fixture.app'
            app.mkdir()
            with (
                patch.dict(os.environ, env, clear=True),
                patch.object(sys, 'argv', ['sign-release.py', str(app)]),
                patch.object(SIGNER.subprocess, 'run', side_effect=execute),
                patch.object(SIGNER.subprocess, 'check_output', side_effect=['0 valid identities', SIGNER.CERTIFICATE_SHA1]),
                patch.object(SIGNER, 'user_trust', side_effect=trust or [{}, {}]),
            ):
                try:
                    SIGNER.main()
                    result = None
                except (RuntimeError, subprocess.CalledProcessError) as error:
                    result = error
        return calls, result

    def test_personal_mac_never_changes_trust(self):
        calls, error = self.exercise(hosted=False)
        self.assertIsInstance(error, RuntimeError)
        self.assertFalse(any('add-trusted-cert' in x for x in calls))
        self.assertTrue(any('cleanup' in x for x in calls))

    def test_hosted_worker_restores_owned_trust_and_keychain(self):
        calls, error = self.exercise()
        self.assertIsNone(error)
        self.assertEqual(sum('add-trusted-cert' in x for x in calls), 1)
        self.assertEqual(sum('remove-trusted-cert' in x for x in calls), 1)
        self.assertTrue(any('cleanup' in x for x in calls))

    def test_signing_failure_still_restores_both(self):
        calls, error = self.exercise(fail_sign=True)
        self.assertIsInstance(error, subprocess.CalledProcessError)
        self.assertTrue(any('remove-trusted-cert' in x for x in calls))
        self.assertTrue(any('cleanup' in x for x in calls))

    def test_existing_trust_is_not_overwritten(self):
        calls, error = self.exercise(trust=[{SIGNER.CERTIFICATE_SHA1: {}}])
        self.assertIsInstance(error, RuntimeError)
        self.assertFalse(any('add-trusted-cert' in x for x in calls))
        self.assertTrue(any('cleanup' in x for x in calls))

    def test_restore_drift_fails_after_keychain_cleanup(self):
        calls, error = self.exercise(trust=[{}, {'unexpected': {}}])
        self.assertIsInstance(error, RuntimeError)
        self.assertTrue(any('cleanup' in x for x in calls))


if __name__ == '__main__':
    unittest.main()
