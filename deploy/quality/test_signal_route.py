"""Jenkins action -> approved inventory -> broker packets, without a live broker."""
from dataclasses import asdict, replace
import json
import os
from pathlib import Path
import socket
import struct
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from container_signal import Blocked, Run, fingerprint
from rollout import TARGETS, digest, execute, recovery_source
from signal_broker import exchange
from test_container_signal import PLAN, MemoryBroker, NEW


class DockerRouteTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.package = self.root / 'out'
        self.package.mkdir()
        hbbs = self.package / 'hbbs'
        hbbs.write_bytes(b'signal candidate')
        self.checksum = digest(hbbs)
        (self.package / 'SHA256SUMS').write_text(self.checksum + '  hbbs\n')
        self.approved = replace(PLAN, hbbs_sha256=self.checksum)
        self.entry = dict(address='1.1.1.4', mode='docker', docker=asdict(self.approved))
        self.nodes = {name: dict(address=f'1.1.1.{i}', interface='eth0', mbps=100, previous=None)
                      for i, name in enumerate(TARGETS, 1)}
        self.nodes['signal'] = self.entry
        self.executor = PLAN.revision
        self.path = self.root / 'plan'
        env = dict(DESK_PLAN=str(self.path), NODE_NAME='poolaidesk-signal', JOB_NAME='quality',
                   BUILD_NUMBER='8', RECOVER_BUILD='', RECOVERY_APPROVAL=str(self.root / 'recover'))
        self.enterContext(patch.dict(os.environ, env))
        self.save()
        self.run_id = Run(self.approved, '8', digest(self.path))
        self.state = MemoryBroker(self.run_id)
        self.state.pending = replace(NEW, binary=self.checksum)
        self.enterContext(patch('rollout.ContainerSignal', side_effect=self.policy))
        self.channel = self.enterContext(patch('signal_broker.exchange', side_effect=self.packet))
        self.native = self.enterContext(patch('rollout.Deployment', side_effect=AssertionError))

    @staticmethod
    def policy(*args, **kwargs):
        from container_signal import ContainerSignal
        return ContainerSignal(*args, **kwargs, clock=lambda: 1000)

    def save(self, raw=None):
        self.path.write_text(raw or json.dumps(dict(revision=PLAN.revision, nodes=self.nodes)))
        os.environ['PLAN_SHA'] = digest(self.path)

    def packet(self, data):
        req = json.loads(data)
        self.assertEqual(req['run'], asdict(self.run_id))
        self.assertEqual(req['phase'], self.phase)
        self.assertEqual(req['job'], 'quality')
        self.assertEqual(req['build'], os.environ['BUILD_NUMBER'])
        snapshot = self.state.snapshot
        if req['operation'] == 'read':
            result = asdict(snapshot)
        else:
            self.assertEqual(req['expected'], asdict(snapshot))
            if req['operation'] == 'healthy':
                result = asdict(self.state.healthy(self.run_id, snapshot, req['id']))
            else:
                self.assertEqual(req['operation'], 'change')
                self.state.change(self.run_id, req['action'], snapshot)
                result = True
        return json.dumps(dict(request=fingerprint(req), result=result)).encode()

    def action(self, phase):
        self.phase = phase
        execute(phase, 'signal', self.executor, self.package)

    def approve_recovery(self, checksum):
        os.environ.update(BUILD_NUMBER='10', RECOVER_BUILD='8')
        (self.root / 'recover').write_text(json.dumps(dict(
            job='quality', action='recover', target='signal', revision=PLAN.revision,
            build='8', plan_sha256=digest(self.path), payload_sha256=checksum,
            executor_revision=self.executor, executor_build='10', original_tag='poolai-v1.5.24',
            restore_start=999, restore_end=1100)))
        with patch('rollout.subprocess.check_output', return_value=PLAN.revision + ' refs/tags/poolai-v1.5.24'), \
                patch('rollout.subprocess.run') as ancestry:
            rev, sha = recovery_source(self.executor, 'signal')
            ancestry.assert_called_once_with(['git', 'merge-base', '--is-ancestor', PLAN.revision,
                                               self.executor], check=True, timeout=15)
            os.environ.update(RECOVERY_REVISION=rev, RECOVERY_SHA=sha)

    def test_switch_then_approved_recovery_without_rebuild(self):
        self.action('preflight')
        self.assertFalse(self.state.actions)
        self.action('apply')
        self.package = self.root / 'missing'
        self.executor = 'c' * 40
        self.approve_recovery('f' * 64)
        with self.assertRaisesRegex(Blocked, 'unapproved hbbs'):
            self.action('recover')
        self.approve_recovery(self.checksum)
        self.action('recover')
        self.action('recover')
        self.assertEqual(self.state.actions, ['stage', 'stop_original', 'start_candidate',
                                              'stop_candidate', 'start_original'])
        self.native.assert_not_called()

    def test_no_journal_is_not_recovery(self):
        self.approve_recovery(self.checksum)
        with self.assertRaisesRegex(Blocked, 'missing recovery journal'):
            self.action('recover')
        self.assertFalse(self.state.actions)

    def test_same_build_and_external_rollback(self):
        self.action('apply')
        self.package = self.root / 'missing'
        self.action('rollback')
        self.assertEqual(self.state.snapshot.original.state, 'running')
        with patch('rollout.ready') as probe:
            self.action('restored-external')
            probe.assert_called_once_with(True, '1.1.1.4')

    def test_ambiguous_approval_rejected_before_transport(self):
        raw = self.path.read_text()
        for value in [raw.replace('"image":', '"image":null,"image":'),
                      raw.replace('"mode":', '"previous":null,"mode":'),
                      raw.replace('"mode":', '"unit_sha256":null,"mode":'),
                      raw.replace('"mode": "docker"', '"mode": "unexpected"'),
                      raw.replace('"interface":', '"docker":{},"interface":'),
                      raw.replace('"window_end": 1100', '"window_end": NaN')]:
            self.assertNotEqual(value, raw)
            self.save(value)
            with self.assertRaises(RuntimeError):
                self.action('preflight')
        self.channel.assert_not_called()

    def test_plan_and_package_drift_fail_closed(self):
        self.path.write_text(self.path.read_text() + ' ')
        with self.assertRaisesRegex(RuntimeError, 'plan mismatch'):
            self.action('apply')
        self.save()
        (self.package / 'hbbs').write_bytes(b'changed')
        with self.assertRaisesRegex(RuntimeError, 'package mismatch'):
            self.action('apply')
        self.channel.assert_not_called()

    def test_broker_unavailable_or_unrelated_no_native_fallback(self):
        for response in (OSError('private details'), b'{"request":"x","result":true}',
                         b'{"request":"x","request":"y"}', b'not json'):
            self.channel.side_effect = [response]
            with self.assertRaisesRegex(Blocked, '^broker read failed$'):
                self.action('apply')
        self.native.assert_not_called()
        self.assertFalse(self.state.actions)

    def test_socket_rejects_unknown_peer_before_sending(self):
        with patch('signal_broker.os.geteuid', create=True, return_value=1001), \
                patch.object(socket, 'AF_UNIX', 1, create=True), \
                patch.object(socket, 'SO_PEERCRED', 17, create=True), \
                patch.object(socket, 'SOCK_SEQPACKET', 5, create=True), \
                patch.object(socket, 'socket') as factory:
            sock = factory.return_value.__enter__.return_value
            sock.getsockopt.return_value = struct.pack('iII', 25, 1000, 1000)
            with self.assertRaisesRegex(Blocked, 'identity'):
                exchange(b'test')
            sock.send.assert_not_called()

    def test_different_original_tag_or_changed_approval_blocks_recovery(self):
        self.approve_recovery(self.checksum)
        with patch('rollout.subprocess.check_output', return_value='b'*40 + ' refs/tags/poolai-v1.5.24'):
            with self.assertRaisesRegex(RuntimeError, 'tag drift'):
                recovery_source(self.executor, 'signal')
        approval = self.root / 'recover'
        approval.write_text(approval.read_text() + ' ')
        with self.assertRaisesRegex(RuntimeError, 'approval changed'):
            self.action('recover')
        self.channel.assert_not_called()
