"""Run on isolated PoolAIDesk nodes; never change the relay daemon or the directory."""
import argparse
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import tempfile
import time

from check_quality import check
from container_signal import ContainerSignal, validate_plan
from signal_broker import SignalBroker, strict_json


TARGETS = ('quality-1', 'quality-2', 'quality-3', 'signal')
HERE = Path(__file__).resolve().parent


def require(ok, reason):
    if not ok:
        raise RuntimeError(reason)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def inventory(path, revision, plan_sha=None):
    raw = path.read_bytes()
    if plan_sha is not None:
        require(hashlib.sha256(raw).hexdigest() == plan_sha, 'plan mismatch')
    plan = strict_json(raw)
    require(type(plan) is dict and set(plan) == {'revision', 'nodes'}, 'invalid plan fields')
    require(re.fullmatch('[0-9a-f]{40}', revision) and plan['revision'] == revision,
            'unapproved revision')
    nodes = plan['nodes']
    require(set(nodes) == set(TARGETS), 'expected three responders and one signal server')
    addresses = set()
    for name, entry in nodes.items():
        require(type(entry) is dict and type(entry.get('address')) is str, 'invalid endpoint')
        ip = ipaddress.IPv4Address(entry['address'])
        require(ip.is_global and not ip.is_multicast, 'invalid public endpoint')
        if name == 'signal' and entry.get('mode') == 'docker':
            require(set(entry) == {'address', 'mode', 'docker'}, 'mixed signal plan')
            validate_plan(entry['docker'], revision)
            continue
        keys = {'address', 'previous', 'unit_sha256'} if name == 'signal' else {
            'address', 'interface', 'mbps', 'previous'}
        require(set(entry) == keys, 'unexpected native fields or mode')
        previous = entry['previous']
        if name == 'signal' or previous is not None:
            require(re.fullmatch('[0-9a-f]{64}', previous or ''), 'missing baseline digest')
        if name == 'signal':
            require(re.fullmatch('[0-9a-f]{64}', entry['unit_sha256']), 'unverified signal unit')
        else:
            addresses.add(ip)
            require(re.fullmatch(r'[a-zA-Z0-9_.-]{1,15}', entry['interface']) and
                    type(entry['mbps']) is int and entry['mbps'] > 0, 'uncalibrated responder')
    require(len(addresses) == 3, 'duplicate responder')
    return nodes


def ready(signal, address):
    if signal:
        with socket.create_connection((address, 21116), timeout=2):
            pass
        # Standard empty TestNatRequest on hbbs' NAT listener (framed protobuf).
        with socket.create_connection((address, 21115), timeout=2) as conn:
            conn.sendall(b'\x0c\xa2\x01\x00')
            with conn.makefile('rb') as stream:
                size = stream.read(1)
                require(size and size[0] in (20, 24, 28), 'invalid NAT frame')
                reply = stream.read(size[0] >> 2)
                require(len(reply) == size[0] >> 2 and reply[:2] == b'\xaa\x01' and
                        reply[2] == len(reply) - 3 and reply[3] == 8 and
                        all(v & 128 for v in reply[4:-1]) and reply[-1] < 128,
                        'invalid NAT response')
                port = sum((v & 127) << (7 * i) for i, v in enumerate(reply[4:]))
                require(0 < port <= 65535, 'invalid NAT port')
    else:
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as client:
            client.connect((address, 21117))
            require(len(check(client)) == 8, 'responder failed 8/8')


def replace(path, data, mode):
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as f:
        tmp = Path(f.name)
        try:
            f.write(data)
            f.flush()
            os.fsync(f.fileno())
            tmp.chmod(mode)
        except BaseException:
            f.close()
            tmp.unlink()
            raise
    try:
        os.replace(tmp, path)
    finally:
        tmp.unlink(missing_ok=True)


def recovery_digest(approval, job, current_build, original, target, revision, plan_sha):
    require(re.fullmatch('[1-9][0-9]{0,11}', original) and int(original) < int(current_build),
            'invalid original build')
    expected = approval.get('payload_sha256', '')
    require(re.fullmatch('[0-9a-f]{64}', expected) and approval == {
        'job': job, 'build': original, 'target': target, 'revision': revision,
        'plan_sha256': plan_sha, 'payload_sha256': expected, 'action': 'recover',
    }, 'unapproved recovery')
    return expected


def external(action, target, entry):
    if action == 'restored-external' and target != 'signal' and entry['previous'] is None:
        # Silence over UDP is not evidence of absence. The node has already
        # attested inactive/disabled and no payload; never call this public health.
        print(target, 'first install reverted; local absence only')
        return
    ready(target == 'signal', entry['address'])


def artifact_digest(package, name):
    rows = [line.split() for line in (package / 'SHA256SUMS').read_text().splitlines()]
    require(all(len(row) == 2 and re.fullmatch('[0-9a-f]{64}', row[0]) for row in rows),
            'invalid artifact manifest')
    sums = {filename: checksum for checksum, filename in rows}
    require(len(sums) == len(rows) and sums.get(name) == digest(package / name), 'package mismatch')
    return sums[name]


class Deployment:
    def __init__(self, target, entry, revision, root=Path('/opt'), package=HERE / 'out',
                 *, plan_sha=None, recovery=None):
        self.target = target
        self.plan_sha = plan_sha
        self.recovery = recovery is not None
        self.signal = target == 'signal'
        self.entry = entry
        self.unit = 'rustdesk-hbbs.service' if self.signal else 'poolaidesk-quality.service'
        self.name = 'hbbs' if self.signal else 'agent.py'
        base = root / ('poolaidesk-hbbs' if self.signal else 'poolaidesk-quality')
        self.live = base / 'current' / self.name
        self.backup = base / 'rollback' / revision
        self.source = package / self.name
        self.owner = self.backup.parent / 'latest-slot'
        if self.recovery:
            self.expected = recovery  # original approved artifact, not a rebuild
        else:
            self.expected = artifact_digest(package, self.name)
        self.previous = entry['previous']
        self.mode = 0o755 if self.signal else 0o644

    def system(self, action, *args):
        prefix = ['sudo', '-n'] if action in ('restart', 'enable', 'disable', 'stop') else []
        return subprocess.check_output(prefix + ['/usr/bin/systemctl', action, *args, self.unit],
                                       text=True, timeout=45).strip()

    def state(self):
        return self.system('show', '--value', '-p', 'ActiveState'), self.system(
            'show', '--value', '-p', 'UnitFileState')

    def healthy(self, expected):
        for attempt in range(6):
            try:
                require(self.state() == ('active', 'enabled'), 'unit not ready')
                require(digest(self.live) == expected, 'installed digest mismatch')
                if self.signal:
                    pid = int(self.system('show', '--value', '-p', 'MainPID'))
                    require(pid > 1 and digest(Path('/proc') / str(pid) / 'exe') == expected,
                            'unexpected running signal binary')
                ready(self.signal, '127.0.0.1')
                return
            except (OSError, RuntimeError):
                if attempt == 5:
                    raise
                time.sleep(0.5)

    def verify_environment(self):
        require(not self.live.is_symlink() and self.live.parent.resolve() == self.live.parent
                and self.live.parent.is_dir(), 'unmanaged installation path')
        require(not self.backup.is_symlink() and self.backup.parent.is_dir() and
                self.backup.parent.resolve() == self.backup.parent, 'rollback slot not ready')
        unit = Path(self.system('show', '--value', '-p', 'FragmentPath'))
        expected = self.entry['unit_sha256'] if self.signal else digest(HERE / self.unit)
        require(digest(unit) == expected and not self.system('show', '--value', '-p', 'DropInPaths')
                and self.system('show', '--value', '-p', 'NeedDaemonReload') == 'no',
                'unexpected unit configuration')
        if self.signal:
            user = self.system('show', '--value', '-p', 'User')
            require(user not in ('', 'root', '0') and
                    ('path=' + str(self.live) + ' ;') in self.system('show', '--value', '-p', 'ExecStart'),
                    'expected isolated unprivileged native signal unit')
        else:
            text = Path('/etc/poolaidesk-quality/node.conf').read_text().splitlines()
            require(text == ['INTERFACE=' + self.entry['interface'], 'MBPS=' + str(self.entry['mbps'])]
                    and self.entry['interface'] in dict(socket.if_nameindex()).values(),
                    'node calibration mismatch')

    def preflight(self):
        require(not self.recovery, 'recovery cannot deploy')
        self.verify_environment()
        require(not self.backup.exists(), 'rollback slot already exists')
        if self.previous is None:
            require(not self.live.exists() and self.state() == ('inactive', 'disabled'),
                    'first install requires inactive empty responder')
        else:
            require(digest(self.live) == self.previous, 'baseline drift')
            self.healthy(self.previous)

    def apply(self):
        self.preflight()
        self.backup.mkdir(mode=0o700)
        if self.previous is not None:
            saved = self.backup / self.name
            replace(saved, self.live.read_bytes(), self.mode)
            require(digest(saved) == self.previous, 'backup mismatch')
        payload = self.source.read_bytes()
        require(hashlib.sha256(payload).hexdigest() == self.expected, 'artifact changed')
        replace(self.backup / 'target', self.receipt(), 0o600)
        replace(self.owner, self.backup.name.encode(), 0o600)
        replace(self.live, payload, self.mode)
        try:
            if self.previous is None:
                self.system('enable')
            self.system('restart')
            self.healthy(self.expected)
        except Exception:
            self.rollback()
            raise

    def receipt(self):
        return json.dumps(dict(target=self.target, slot=self.backup.name, plan=self.plan_sha,
                               previous=self.previous, expected=self.expected), sort_keys=True).encode()

    def rollback(self):
        self.verify_environment()
        journal = self.backup / 'target'
        require(not journal.is_symlink(), 'invalid journal path')
        if not journal.exists():
            require(not self.recovery, 'missing recovery journal')
            self.preflight()
            return
        require(journal.read_bytes() == self.receipt() and not self.owner.is_symlink() and
                self.owner.read_text() == self.backup.name, 'unrelated rollback slot')
        current = digest(self.live) if self.live.exists() else None
        require(current in (self.expected, self.previous), 'refusing to overwrite drift')
        phase = self.backup / 'restore-state'
        require(not phase.is_symlink(), 'invalid recovery state')
        state = phase.read_text() if phase.exists() else 'pending'
        require(state in ('pending', 'restoring', 'restored'), 'unknown recovery state')
        if state == 'restored':
            require(current == self.previous, 'post-recovery drift')
            if self.previous is None:
                require(self.state() == ('inactive', 'disabled'), 'responder state changed')
            else:
                self.healthy(self.previous)
            return
        if self.previous is not None:
            saved = self.backup / self.name
            require(not saved.is_symlink(), 'invalid backup path')
            payload = saved.read_bytes()
            require(hashlib.sha256(payload).hexdigest() == self.previous, 'backup corrupted')
        # Record intent before replacing the file. The old bytes alone do not
        # tell us which build the process is still running after an interruption.
        replace(phase, b'restoring', 0o600)
        if self.previous is None:
            self.system('stop')
            self.system('disable')
            self.live.unlink(missing_ok=True)
            require(self.state() == ('inactive', 'disabled') and not self.live.exists(),
                    'initial state not restored')
        else:
            if current != self.previous:
                replace(self.live, payload, self.mode)
            self.system('restart')
            self.healthy(self.previous)
        replace(phase, b'restored', 0o600)


def recovery_source(executor, target):
    # The recovery tool runs from current pinned main; the slot is identified
    # by its own immutable tag, never by executing code from the old revision.
    raw = Path(os.environ['RECOVERY_APPROVAL']).read_bytes()
    approval = strict_json(raw)
    original = approval['revision']
    tag = approval['original_tag']
    require(approval['executor_revision'] == executor and
            approval['executor_build'] == os.environ['BUILD_NUMBER'] and
            approval['target'] == target and approval['plan_sha256'] == os.environ['PLAN_SHA'] and
            re.fullmatch('[0-9a-f]{40}', original) and
            re.fullmatch(r'poolai-v[0-9]+\.[0-9]+\.[0-9]+', tag), 'unapproved recovery source')
    ref = 'refs/tags/' + tag
    remote = subprocess.check_output(['git', 'ls-remote', '--refs', 'origin', ref],
                                     text=True, timeout=30).split()
    require(remote == [original, ref], 'original tag drift')
    subprocess.run(['git', 'merge-base', '--is-ancestor', original, executor], check=True, timeout=15)
    return original, hashlib.sha256(raw).hexdigest()


def execute(action, target, revision, package=HERE / 'out'):
    plan_sha = os.environ['PLAN_SHA']
    executor = revision
    if action == 'recover' or (action == 'restored-external' and os.environ.get('RECOVER_BUILD')):
        revision = os.environ['RECOVERY_REVISION']
    node = inventory(Path(os.environ['DESK_PLAN']), revision, plan_sha)[target]
    if action in ('external', 'restored-external'):
        external(action, target, node)
        return
    require(os.environ['NODE_NAME'] == 'poolaidesk-' + target, 'wrong agent')
    current = os.environ['BUILD_NUMBER']
    require(re.fullmatch('[1-9][0-9]{0,11}', current), 'invalid build')
    build = current
    recovery = window = approval_sha = None
    if action == 'recover':
        build = os.environ['RECOVER_BUILD']
        raw = Path(os.environ['RECOVERY_APPROVAL']).read_bytes()
        approval_sha = hashlib.sha256(raw).hexdigest()
        require(approval_sha == os.environ['RECOVERY_SHA'], 'recovery approval changed')
        approval = strict_json(raw)
        require(approval.pop('executor_revision') == executor and
                approval.pop('executor_build') == current and approval.pop('original_tag'),
                'different recovery executor')
        if node.get('mode') == 'docker':
            start, end = approval.pop('restore_start'), approval.pop('restore_end')
            require(type(start) is int and type(end) is int and 0 < start < end <= start + 3600,
                    'invalid recovery window')
            window = (start, end)
        recovery = recovery_digest(approval, os.environ['JOB_NAME'], current, build,
                                   target, revision, plan_sha)
    if node.get('mode') == 'docker':
        # No native lock, sudo or unit lookup: the broker owns the exclusive lease.
        expected = node['docker']['hbbs_sha256'] if action == 'rollback' else (
            recovery or artifact_digest(package, 'hbbs'))
        broker = SignalBroker(os.environ['JOB_NAME'], current, action, approval_sha)
        deployment = ContainerSignal(node['docker'], revision, build, expected, broker,
                                     plan_sha256=plan_sha, recovery_window=window)
        if recovery:
            deployment.rollback(require_receipt=True)
        else:
            getattr(deployment, action)()
        return

    import fcntl
    deployment = Deployment(target, node, revision + '-' + build, package=package,
                            plan_sha=plan_sha, recovery=recovery)
    lock_path = deployment.backup.parent / '.lock'
    require(lock_path.resolve() == lock_path, 'invalid lock path')
    with lock_path.open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if recovery:
            deployment.rollback()
        else:
            getattr(deployment, action)()


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('action', choices=['preflight', 'apply', 'rollback', 'recover',
                                           'external', 'restored-external', 'recovery-source'])
    parser.add_argument('target', choices=TARGETS)
    args = parser.parse_args()
    revision = Path('revision.txt').read_text().strip()
    if args.action == 'recovery-source':
        print(*recovery_source(revision, args.target))
        raise SystemExit(0)
    execute(args.action, args.target, revision)
    print(args.target, args.action, revision, 'OK')
