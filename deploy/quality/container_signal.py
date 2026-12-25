"""Tokyo hbbs cutover policy. Only a trusted Jenkins node broker can perform I/O."""
from dataclasses import asdict, dataclass
import hashlib
import json
import re
import time
from typing import Literal, Protocol


class Blocked(RuntimeError):
    pass


def require(ok, reason):
    if not ok:
        raise Blocked(reason)


def fingerprint(value):
    data = json.dumps(value, sort_keys=True, separators=(',', ':'), allow_nan=False)
    return hashlib.sha256(data.encode('utf-8')).hexdigest()


def sha(value):
    return type(value) is str and re.fullmatch('[0-9a-f]{64}', value) is not None


@dataclass(frozen=True, repr=False)
class Approval:
    revision: str
    original_id: str
    relay_id: str
    relay_sha256: str
    previous_image: str
    image: str
    previous: str
    hbbs_sha256: str
    config_sha256: str
    window_start: int
    window_end: int
    rollback_end: int


def validate_plan(plan, revision):
    try:
        a = Approval(**plan)
    except TypeError:
        raise Blocked('invalid docker approval fields') from None
    require(type(revision) is str and re.fullmatch('[0-9a-f]{40}', revision)
            and a.revision == revision, 'unapproved revision')
    require(all(sha(v) for v in (a.original_id, a.relay_id, a.relay_sha256, a.previous,
                                 a.hbbs_sha256, a.config_sha256)) and a.original_id != a.relay_id,
            'invalid container identity or digest')
    for ref in (a.previous_image, a.image):
        require(type(ref) is str and re.fullmatch(
            r'[a-z0-9]+(?:[.-][a-z0-9]+)+(?:/[a-z0-9]+(?:[._-][a-z0-9]+)*)+@sha256:[0-9a-f]{64}',
            ref), 'expected a fully qualified immutable image')
    require(a.previous_image.split('@')[1] != a.image.split('@')[1], 'unchanged image')
    require(type(a.window_start) is int and type(a.window_end) is int
            and type(a.rollback_end) is int and 0 < a.window_start < a.window_end
            and 300 <= a.rollback_end - a.window_end <= 3600, 'invalid maintenance window')
    return a


@dataclass(frozen=True, repr=False)
class Run:
    approval: Approval
    build: str
    plan_sha256: str

    @property
    def binding(self):
        return fingerprint(asdict(self))


@dataclass(frozen=True, repr=False)
class Configuration:
    network: str
    command: str
    mounts: str
    data: str
    key_paths: str
    runtime: str
    restart: str
    data_persistent: bool
    keys_protected: bool

    def digest(self):
        require(all(sha(v) for v in (self.network, self.command, self.mounts, self.data,
                                     self.key_paths, self.runtime))
                and self.data_persistent is True and self.keys_protected is True
                and self.restart == 'unless-stopped', 'unsupported or incomplete configuration')
        return fingerprint(asdict(self))


@dataclass(frozen=True, repr=False)
class Container:
    id: str
    image: str
    binary: str
    config: Configuration
    state: str


@dataclass(frozen=True, repr=False)
class Snapshot:
    binding: str
    node: str
    site: str
    manual: bool
    exclusive: bool
    recoverable: bool
    image_verified: bool
    observed_at: int
    active_sessions: int
    generation: str
    relay_id: str
    relay_sha256: str
    relay_healthy: bool
    original: Container
    candidate: Container | None
    receipt: str | None


@dataclass(frozen=True, repr=False)
class Health:
    generation: str
    id: str
    binary: str
    tcp: bool
    nat: bool


Action = Literal['stage', 'stop_original', 'start_candidate', 'stop_candidate', 'start_original']


class Broker(Protocol):
    def read(self, run: Run) -> Snapshot: ...
    def change(self, run: Run, action: Action, expected: Snapshot) -> None: ...
    def healthy(self, run: Run, expected: Snapshot, container_id: str) -> Health: ...


class ContainerSignal:
    def __init__(self, plan, revision, build, hbbs_sha256, broker: Broker, *,
                 plan_sha256, clock=time.time, recovery_window=None):
        approval = validate_plan(plan, revision)
        require(type(build) is str and re.fullmatch('[1-9][0-9]{0,11}', build), 'invalid build')
        require(approval.hbbs_sha256 == hbbs_sha256, 'unapproved hbbs artifact')
        require(sha(plan_sha256), 'missing approved plan digest')
        self.run = Run(approval, build, plan_sha256)
        self.recovery_window = recovery_window
        self.broker = broker
        self.clock = clock

    def _read(self, *, forward=False):
        a = self.run.approval
        try:
            s = self.broker.read(self.run)
        except Exception:
            raise Blocked('broker read failed') from None
        require(type(s) is Snapshot and s.binding == self.run.binding and s.manual is True
                and s.node == 'poolaidesk-signal' and s.site == 'tokyo' and sha(s.generation)
                and s.exclusive is True and s.recoverable is True, 'unverified managed transaction')
        require(s.relay_id == a.relay_id and s.relay_sha256 == a.relay_sha256
                and s.relay_healthy is True, 'relay drift or unavailable')
        old, new = s.original, s.candidate
        require(type(old) is Container and old.id == a.original_id and old.image == a.previous_image
                and old.binary == a.previous and old.state in ('running', 'stopped')
                and type(old.config) is Configuration and old.config.digest() == a.config_sha256,
                'original container drift')
        if new is None:
            require(s.receipt is None and old.state == 'running', 'unowned interruption')
        else:
            require(type(new) is Container and sha(new.id) and new.id not in (old.id, a.relay_id)
                    and new.image == a.image and new.binary == a.hbbs_sha256
                    and type(new.config) is Configuration and new.config.digest() == a.config_sha256
                    and new.state in ('created', 'running', 'stopped'),
                    'candidate drift')
            require(not (new.state == old.state == 'running'), 'ambiguous writers')
            require(s.receipt == fingerprint([s.binding, s.generation, old.state, new.id, new.state]),
                    'unrelated rollback journal')
        require(type(s.observed_at) is int and 0 <= self.clock() - s.observed_at <= 5,
                'stale observation')
        if forward:
            require(self.recovery_window is None, 'recovery only')
            require(s.image_verified is True, 'candidate provenance missing')
            self._gate(s)
        return s

    def _gate(self, s, *, restoring=False):
        a = self.run.approval
        now = self.clock()
        start, end = a.window_start, a.window_end
        if restoring:
            start, end = self.recovery_window or (start, a.rollback_end)
        require(type(s.observed_at) is int and start <= s.observed_at <= now < end
                and now - s.observed_at <= 5, 'closed window or stale observation')
        require(type(s.active_sessions) is int and s.active_sessions == 0, 'sessions not drained')

    def _healthy(self, s, *, candidate=False, forward=False):
        target = s.candidate if candidate else s.original
        require(target is not None and target.state == 'running', 'signal not running')
        try:
            result = self.broker.healthy(self.run, s, target.id)
        except Exception:
            raise Blocked('signal probe failed') from None
        require(type(result) is Health and result.id == target.id and result.generation == s.generation
                and result.binary == target.binary and result.tcp is True and result.nat is True,
                'signal unhealthy')
        after = self._read(forward=forward)
        require(after.generation == s.generation and after.original == s.original
                and after.candidate == s.candidate, 'signal changed during probe')
        return after

    def _change(self, action, before, old_state, new_state, *, forward=False):
        self._gate(before, restoring=action in ('start_original', 'stop_candidate'))
        try:
            self.broker.change(self.run, action, before)
        except Exception:
            raise Blocked('broker change unresolved') from None
        after = self._read(forward=forward)
        require(after.generation != before.generation and after.original.state == old_state
                and after.candidate is not None and after.candidate.state == new_state
                and (before.candidate is None or before.candidate.id == after.candidate.id),
                'unconfirmed container transition')
        return after

    def _baseline(self):
        s = self._read(forward=True)
        require(s.candidate is None, 'occupied rollback slot')
        return self._healthy(s, forward=True)

    def preflight(self):
        self._baseline()

    def apply(self):
        before = self._baseline()
        try:
            staged = self._change('stage', before, 'running', 'created', forward=True)
            staged = self._healthy(staged, forward=True)
            offline = self._change('stop_original', staged, 'stopped', 'created', forward=True)
            active = self._change('start_candidate', offline, 'stopped', 'running', forward=True)
            self._healthy(active, candidate=True, forward=True)
        except Exception:
            try:
                self.rollback()
            except Exception:
                raise Blocked('rollback unverified; freeze release') from None
            raise Blocked('cutover failed; original verified') from None

    def rollback(self, *, require_receipt=False):
        s = self._read()
        require(not require_receipt or s.receipt is not None, 'missing recovery journal')
        if s.candidate is not None and s.candidate.state == 'running':
            s = self._change('stop_candidate', s, 'stopped', 'stopped')
        if s.original.state == 'stopped':
            s = self._change('start_original', s, 'running', s.candidate.state)
        self._healthy(s)
