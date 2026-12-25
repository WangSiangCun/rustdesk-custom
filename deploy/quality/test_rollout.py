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
from rollout import Deployment, TARGETS, digest, inventory, ready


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
        nodes['signal'].update(previous=self.old, unit_sha256='b' * 64)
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
