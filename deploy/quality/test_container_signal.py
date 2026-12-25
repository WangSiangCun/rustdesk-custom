"""In-memory broker only. No daemon, host files, Jenkins, credentials or network."""
from dataclasses import asdict, replace
import unittest

from container_signal import (Approval, Blocked, Configuration, Container, ContainerSignal,
                              Health, Run, Snapshot, fingerprint)


CONFIG = Configuration(*(c * 64 for c in 'abcdef'), 'unless-stopped', True, True)
PLAN = Approval('a' * 40, '1' * 64, '2' * 64, '3' * 64,
                'registry.invalid/old@sha256:' + '4' * 64, 'registry.invalid/new@sha256:' + '5' * 64,
                '6' * 64, '7' * 64, CONFIG.digest(), 900, 1100, 1500)
RUN = Run(PLAN, '8', '8' * 64)
OLD = Container(PLAN.original_id, PLAN.previous_image, PLAN.previous, CONFIG, 'running')
NEW = Container('9' * 64, PLAN.image, PLAN.hbbs_sha256, CONFIG, 'created')


class MemoryBroker:
    def __init__(self, run=RUN):
        self.run = run
        self.snapshot = Snapshot(run.binding, 'poolaidesk-signal', 'tokyo', True, True, True,
                                 True, 1000, 0, '0' * 64, PLAN.relay_id, PLAN.relay_sha256,
                                 True, OLD, None, None)
        self.actions = []
        self.pending = NEW
        self.faults = {}
        self.bad_health = {}
        self.after_stage = {}

    def job(self, **changes):
        return ContainerSignal(asdict(PLAN) | changes, PLAN.revision, RUN.build, PLAN.hbbs_sha256,
                               self, plan_sha256=RUN.plan_sha256, clock=lambda: 1000)

    def read(self, run):
        return self.snapshot

    def change(self, run, action, expected):
        if expected != self.snapshot or run != self.run:
            raise RuntimeError('stale request')
        self.actions.append(action)
        old, new = expected.original, expected.candidate
        if action == 'stage':
            new = self.pending
        elif action == 'stop_original':
            old = replace(old, state='stopped')
        elif action == 'start_candidate':
            new = replace(new, state='running')
        elif action == 'stop_candidate':
            new = replace(new, state='stopped')
        elif action == 'start_original':
            old = OLD
        else:
            raise AssertionError('unknown operation')
        version = fingerprint(self.actions)
        receipt = fingerprint([run.binding, version, old.state, new.id, new.state])
        self.snapshot = replace(expected, original=old, candidate=new, generation=version,
                                receipt=receipt, **(self.after_stage if action == 'stage' else {}))
        if action in self.faults:
            raise self.faults.pop(action)

    def healthy(self, run, expected, container_id):
        target = expected.original if container_id == OLD.id else expected.candidate
        result = Health(expected.generation, target.id, target.binary, True, True)
        return replace(result, **self.bad_health.get(container_id, {}))


class ContainerSignalTests(unittest.TestCase):
    def test_verified_switch_retains_original_and_reentrant_restore(self):
        b = MemoryBroker()
        b.job().preflight()
        self.assertEqual(b.actions, [])
        b.job().apply()
        self.assertEqual(b.snapshot.original, replace(OLD, state='stopped'))
        self.assertEqual(b.snapshot.candidate, replace(NEW, state='running'))
        with self.assertRaises(Blocked):
            b.job().apply()
        b.job().rollback()
        b.job().rollback()
        self.assertEqual(b.actions, ['stage', 'stop_original', 'start_candidate',
                                     'stop_candidate', 'start_original'])
        self.assertEqual(b.snapshot.original, OLD)
        self.assertEqual(b.snapshot.candidate, replace(NEW, state='stopped'))
        self.assertEqual(b.snapshot.relay_id, PLAN.relay_id)

    def test_approval_rejects_tags_aliases_extra_fields_and_wrong_artifacts(self):
        for changes in ({'image': 'registry.invalid/new:latest'}, {'image': PLAN.previous_image},
                        {'previous_image': 'registry.invalid/old:tag@sha256:' + '4' * 64},
                        {'image': PLAN.image + '\n'}, {'hbbs_sha256': '0' * 64}, {'revision': 'b' * 40},
                        {'relay_id': OLD.id}, {'window_end': True}, {'window_end': 900},
                        {'config_sha256': None}, {'extra': 'untrusted'}):
            with self.subTest(field=list(changes)), self.assertRaises(Blocked):
                MemoryBroker().job(**changes)

    def test_preflight_blocks_unknown_authority_drift_and_unsafe_windows(self):
        for change in ({'binding': '0' * 64}, {'node': 'other'}, {'site': 'unknown'},
                       {'manual': False}, {'exclusive': False}, {'recoverable': None},
                       {'image_verified': False}, {'active_sessions': False}, {'active_sessions': 1},
                       {'active_sessions': None}, {'observed_at': 994}, {'observed_at': 1001},
                       {'relay_id': OLD.id}, {'relay_healthy': False}, {'relay_sha256': 'a' * 64},
                       {'original': replace(OLD, state='stopped')}, {'original': None},
                       {'original': replace(OLD, binary=NEW.binary)}, {'receipt': '0' * 64}):
            b = MemoryBroker()
            b.snapshot = replace(b.snapshot, **change)
            with self.subTest(field=list(change)), self.assertRaises(Blocked):
                b.job().apply()
            self.assertEqual(b.actions, [])
        for change in ({'window_start': 1001}, {'window_end': 1000}):
            b = MemoryBroker()
            job = b.job(**change)
            b.snapshot = replace(b.snapshot, binding=job.run.binding)
            with self.assertRaises(Blocked):
                job.apply()
            self.assertEqual(b.actions, [])

    def test_staged_container_must_match_before_original_is_stopped(self):
        changes = [{k: '0' * 64} for k in ('network', 'command', 'mounts', 'data', 'key_paths', 'runtime')]
        changes += [{'restart': 'always'}, {'data_persistent': False}, {'keys_protected': False},
                    {'keys_protected': 1}]
        candidates = [replace(NEW, config=replace(CONFIG, **c)) for c in changes]
        candidates += [replace(NEW, image=OLD.image), replace(NEW, binary=OLD.binary),
                       replace(NEW, id=PLAN.relay_id), replace(NEW, id=OLD.id)]
        for candidate in candidates:
            b = MemoryBroker()
            b.pending = candidate
            with self.assertRaises(Blocked):
                b.job().apply()
            self.assertEqual(b.actions, ['stage'])
            self.assertEqual(b.snapshot.original, OLD)

    def test_new_session_after_staging_blocks_stop(self):
        b = MemoryBroker()
        b.after_stage = {'active_sessions': 1}
        with self.assertRaises(Blocked):
            b.job().apply()
        self.assertEqual(b.actions, ['stage'])
        self.assertEqual(b.snapshot.original, OLD)

    def test_unhealthy_or_misdirected_readback_restores_and_verifies_old(self):
        for bad in ({'tcp': False}, {'nat': False}, {'binary': OLD.binary}, {'id': OLD.id},
                    {'generation': '0' * 64}):
            b = MemoryBroker()
            b.bad_health[NEW.id] = bad
            with self.assertRaisesRegex(Blocked, 'original verified'):
                b.job().apply()
            self.assertEqual(b.snapshot.original, OLD)
            self.assertEqual(b.snapshot.candidate.state, 'stopped')
            b.bad_health[OLD.id] = {'nat': False}
            with self.assertRaisesRegex(Blocked, 'unhealthy'):
                b.job().rollback()

    def test_lost_replies_and_interrupted_recovery_reconcile_without_repeating_writes(self):
        for action in ('stage', 'stop_original', 'start_candidate'):
            b = MemoryBroker()
            b.faults[action] = RuntimeError('private broker detail')
            with self.assertRaisesRegex(Blocked, '^cutover failed; original verified$'):
                b.job().apply()
            self.assertEqual(b.snapshot.original, OLD)
            self.assertNotEqual(b.snapshot.candidate.state, 'running')
        for action in ('stop_candidate', 'start_original'):
            b = MemoryBroker()
            b.bad_health[NEW.id] = {'nat': False}
            b.faults[action] = RuntimeError('private broker detail')
            with self.assertRaisesRegex(Blocked, '^rollback unverified; freeze release$'):
                b.job().apply()
            b.job().rollback()
            b.job().rollback()
            self.assertEqual(b.actions.count('stop_candidate'), 1)
            self.assertEqual(b.actions.count('start_original'), 1)
            self.assertEqual(b.snapshot.original, OLD)

    def test_recovery_requires_owned_consistent_slot_and_new_write_authority(self):
        for change in ({'receipt': None}, {'generation': '0' * 64}, {'binding': '1' * 64},
                       {'candidate': replace(NEW, state='unknown')}, {'original': OLD},
                       {'active_sessions': 1}, {'observed_at': 990}, {'recoverable': False}):
            b = MemoryBroker()
            b.job().apply()
            b.snapshot = replace(b.snapshot, **change)
            with self.assertRaises(Blocked):
                b.job().rollback()
            self.assertEqual(len(b.actions), 3)

    def test_interrupted_switch_reopens_receipt_but_rejects_different_plan(self):
        b = MemoryBroker()
        b.faults['stop_original'] = KeyboardInterrupt()
        with self.assertRaises(KeyboardInterrupt):
            b.job().apply()
        other = ContainerSignal(asdict(PLAN), PLAN.revision, RUN.build, PLAN.hbbs_sha256,
                                b, plan_sha256='c' * 64, clock=lambda: 1000)
        with self.assertRaises(Blocked):
            other.rollback()
        self.assertEqual(b.actions, ['stage', 'stop_original'])
        b.job().rollback()
        b.job().rollback()
        self.assertEqual(b.actions, ['stage', 'stop_original', 'start_original'])
        self.assertEqual(b.snapshot.original, OLD)

    def test_silent_noop_and_broker_errors_cannot_report_a_successful_switch(self):
        b = MemoryBroker()
        b.change = lambda *args: None
        with self.assertRaisesRegex(Blocked, '^cutover failed; original verified$'):
            b.job().apply()

        def unavailable(*args):
            raise RuntimeError('private broker detail')

        b.healthy = unavailable
        with self.assertRaisesRegex(Blocked, '^signal probe failed$'):
            b.job().apply()
        b.read = unavailable
        with self.assertRaisesRegex(Blocked, '^broker read failed$'):
            b.job().rollback()

    def test_forward_window_closes_after_stop_only_recovery_is_allowed(self):
        b = MemoryBroker()
        job = b.job()
        job.clock = lambda: b.snapshot.observed_at
        change = b.change

        def expire(run, action, expected):
            change(run, action, expected)
            if action == 'stop_original':
                b.snapshot = replace(b.snapshot, observed_at=PLAN.window_end)

        b.change = expire
        with self.assertRaisesRegex(Blocked, 'original verified'):
            job.apply()
        self.assertEqual(b.actions, ['stage', 'stop_original', 'start_original'])
        self.assertEqual(b.snapshot.original, OLD)

    def test_recovery_after_grace_still_requires_explicit_window_and_drain(self):
        b = MemoryBroker()
        job = b.job()
        job.apply()
        job.clock = lambda: PLAN.rollback_end
        b.snapshot = replace(b.snapshot, observed_at=PLAN.rollback_end)
        with self.assertRaisesRegex(Blocked, 'closed window'):
            job.rollback()
        job.recovery_window = (1500, 1800)
        b.snapshot = replace(b.snapshot, active_sessions=1)
        with self.assertRaisesRegex(Blocked, 'not drained'):
            job.rollback(require_receipt=True)
        b.snapshot = replace(b.snapshot, active_sessions=0)
        job.rollback(require_receipt=True)
        self.assertEqual(b.snapshot.original, OLD)
