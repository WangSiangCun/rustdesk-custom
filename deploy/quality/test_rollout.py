import hashlib
import io
import json
from pathlib import Path
import socket
from tempfile import TemporaryDirectory
from threading import Thread
import unittest
from unittest.mock import MagicMock, patch

from agent import Responder
from check_quality import check
from rollout import Deployment, TARGETS, digest, external, inventory, ready, recovery_digest


class RolloutTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.revision = 'a' * 40
        self.old = hashlib.sha256(b'baseline').hexdigest()
        for name in ('agent.py', 'hbbs'):
            (self.root / name).write_bytes(b'new')
        (self.root / 'SHA256SUMS').write_text(''.join(
            f'{digest(self.root / name)}  {name}\n' for name in ('agent.py', 'hbbs')))

    def deployment(self, target, previous):
        job = Deployment(target, {'previous': previous}, self.revision, self.root, self.root)
        job.live.parent.mkdir(parents=True)
        job.backup.parent.mkdir()
        if previous:
            job.live.write_bytes(b'baseline')
        job.verify_environment = MagicMock()
        job.preflight = MagicMock()
        job.system = MagicMock()
        job.healthy = MagicMock()
        return job

    def test_failed_initial_install_restores_empty_slot(self):
        job = self.deployment('quality-1', None)
        job.state = MagicMock(return_value=('inactive', 'disabled'))
        job.healthy.side_effect = RuntimeError('no reply')
        with self.assertRaisesRegex(RuntimeError, 'no reply'):
            job.apply()
        self.assertFalse(job.live.exists())
        job.rollback()
        self.assertFalse(job.live.exists())
        self.assertEqual([c.args[0] for c in job.system.call_args_list],
                         ['enable', 'restart', 'stop', 'disable'])

    def test_signal_recovery_validates_baseline_and_rejects_drift(self):
        job = self.deployment('signal', self.old)
        job.apply()
        self.assertEqual(job.live.read_bytes(), b'new')
        job.live.write_bytes(b'unrelated')
        with self.assertRaisesRegex(RuntimeError, 'drift'):
            job.rollback()
        self.assertEqual(job.live.read_bytes(), b'unrelated')
        job.live.write_bytes(b'new')
        job.rollback()
        self.assertEqual(digest(job.live), self.old)
        job.healthy.assert_called_with(self.old)
        self.assertEqual(job.system.call_count, 2)

    def test_signal_health_failure_restores_old_bytes_before_return(self):
        job = self.deployment('signal', self.old)
        job.healthy.side_effect = [RuntimeError('not healthy'), None]
        with self.assertRaisesRegex(RuntimeError, 'not healthy'):
            job.apply()
        self.assertEqual(digest(job.live), self.old)
        job.healthy.assert_called_with(self.old)

    def test_interrupted_restore_restarts_old_process_exactly_once_on_retry(self):
        job = self.deployment('signal', self.old)
        job.apply()
        job.system.reset_mock()
        job.system.side_effect = [KeyboardInterrupt(), None]
        with self.assertRaises(KeyboardInterrupt):
            job.rollback()
        self.assertEqual(digest(job.live), self.old)
        job.rollback()
        job.rollback()
        self.assertEqual([c.args[0] for c in job.system.call_args_list], ['restart', 'restart'])
        job.healthy.assert_called_with(self.old)

    def test_recovery_across_builds_binds_plan_and_source_without_new_package(self):
        job = self.deployment('signal', self.old)
        job.plan_sha = 'c' * 64
        job.apply()
        job.source.unlink()
        approval = dict(job='quality', build='12', target='signal', revision=self.revision,
                        plan_sha256=job.plan_sha, payload_sha256=job.expected, action='recover')
        for change in (dict(build='13'), dict(job='other'), dict(target='quality-1'),
                       dict(revision='b'*40), dict(plan_sha256='other'), dict(action='apply')):
            with self.assertRaisesRegex(RuntimeError, 'unapproved'):
                recovery_digest(approval | change, 'quality', '14', '12', 'signal',
                                self.revision, job.plan_sha)
        expected = recovery_digest(approval, 'quality', '14', '12', 'signal',
                                   self.revision, job.plan_sha)
        # Simulate a fresh worker with no access to the original workspace.
        recovery = Deployment('signal', job.entry, job.backup.name, self.root,
                              plan_sha=job.plan_sha, recovery=expected)
        recovery.verify_environment = MagicMock()
        recovery.system = MagicMock()
        recovery.healthy = MagicMock()
        with self.assertRaisesRegex(RuntimeError, 'cannot deploy'):
            recovery.apply()
        for drift in ('other-plan', 'another-build'):
            recovery.plan_sha = drift if drift == 'other-plan' else job.plan_sha
            if drift == 'another-build':
                recovery.owner.write_text(drift)
            with self.assertRaisesRegex(RuntimeError, 'unrelated'):
                recovery.rollback()
            recovery.system.assert_not_called()
        recovery.owner.write_text(job.backup.name)
        recovery.rollback()
        recovery.rollback()
        self.assertEqual(digest(job.live), self.old)
        recovery.system.assert_called_once_with('restart')
        recovery.healthy.assert_called_with(self.old)

    def test_recovery_verifies_backup_and_refuses_missing_journal(self):
        job = self.deployment('quality-1', self.old)
        job.apply()
        job.system.reset_mock()
        (job.backup / job.name).write_bytes(b'bad')
        with self.assertRaisesRegex(RuntimeError, 'corrupted'):
            job.rollback()
        job.recovery = True
        (job.backup / 'target').unlink()
        with self.assertRaisesRegex(RuntimeError, 'missing recovery journal'):
            job.rollback()
        job.system.assert_not_called()
        self.assertEqual(digest(job.live), job.expected)

    def test_external_restoration_only_probes_existing_services(self):
        with patch('rollout.ready') as probe:
            external('restored-external', 'quality-1', {'previous': None})
            probe.assert_not_called()
            external('restored-external', 'signal', {'previous': self.old, 'address': '127.0.0.1'})
            probe.assert_called_once_with(True, '127.0.0.1')

    def test_modified_package_is_not_installed(self):
        job = self.deployment('signal', self.old)
        job.source.write_bytes(b'unexpected')
        with self.assertRaisesRegex(RuntimeError, 'artifact changed'):
            job.apply()
        self.assertEqual(digest(job.live), self.old)
        job.system.assert_not_called()

    def test_plan_binds_source_and_calibration(self):
        path = self.root / 'plan.json'
        nodes = {name: dict(address=f'1.1.1.{i}', interface='eth0', mbps=100, previous=None)
                 for i, name in enumerate(TARGETS, 1)}
        nodes['signal'] = dict(address='1.1.1.4', previous=self.old, unit_sha256='b' * 64)
        plan = dict(revision=self.revision, nodes=nodes)
        path.write_text(json.dumps(plan))
        self.assertEqual(inventory(path, self.revision), nodes)
        with self.assertRaisesRegex(RuntimeError, 'revision'):
            inventory(path, 'c' * 40)
        nodes['quality-2']['mbps'] = 0
        path.write_text(json.dumps(plan))
        with self.assertRaisesRegex(RuntimeError, 'uncalibrated'):
            inventory(path, self.revision)

    def test_signal_readiness_requires_framed_response(self):
        with patch('socket.create_connection') as connect:
            conn = connect.return_value.__enter__.return_value
            conn.makefile.side_effect = [io.BytesIO(b'\x18\xaa\x01\x03\x08\x80\x01'),
                                         io.BytesIO(b'\x18\xaa\x01\x03\x08')]
            ready(True, '127.0.0.1')
            with self.assertRaisesRegex(RuntimeError, 'invalid NAT response'):
                ready(True, '127.0.0.1')

    def test_external_check_on_local_udp_socket(self):
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as server, \
                socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as client:
            server.bind(('127.0.0.1', 0))
            server.settimeout(1)
            client.connect(server.getsockname())

            def echo():
                responder = Responder()
                for _ in range(8):
                    packet, peer = server.recvfrom(23)
                    server.sendto(responder.reply(packet, peer[0], 1, 42), peer)

            worker = Thread(target=echo)
            worker.start()
            samples = check(client)
            worker.join(2)
            self.assertFalse(worker.is_alive())
            self.assertEqual({i: load for i, (_, load) in samples.items()}, dict.fromkeys(range(8), 42))
