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


TARGETS = ('quality-1', 'quality-2', 'quality-3', 'signal')
HERE = Path(__file__).resolve().parent


def require(ok, reason):
    if not ok:
        raise RuntimeError(reason)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def inventory(path, revision):
    plan = json.loads(path.read_text())
    require(re.fullmatch('[0-9a-f]{40}', revision) and plan['revision'] == revision,
            'unapproved revision')
    nodes = plan['nodes']
    require(set(nodes) == set(TARGETS), 'expected three responders and one signal server')
    addresses = set()
    for name, entry in nodes.items():
        ip = ipaddress.IPv4Address(entry['address'])
        require(ip.is_global and not ip.is_multicast, 'invalid public endpoint')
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


class Deployment:
    def __init__(self, target, entry, revision, root=Path('/opt'), package=HERE / 'out'):
        self.signal = target == 'signal'
        self.entry = entry
        self.unit = 'rustdesk-hbbs.service' if self.signal else 'poolaidesk-quality.service'
        self.name = 'hbbs' if self.signal else 'agent.py'
        base = root / ('poolaidesk-hbbs' if self.signal else 'poolaidesk-quality')
        self.live = base / 'current' / self.name
        self.backup = base / 'rollback' / revision
        self.source = package / self.name
        sums = {name: sha for sha, name in (row.split() for row in
                (package / 'SHA256SUMS').read_text().splitlines())}
        self.expected = sums[self.name]
        require(digest(self.source) == self.expected, 'package mismatch')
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

    def preflight(self):
        require(not self.live.is_symlink() and self.live.parent.resolve() == self.live.parent
                and self.live.parent.is_dir(), 'unmanaged installation path')
        require(not self.backup.exists() and self.backup.parent.is_dir() and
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
        replace(self.backup / 'target', self.expected.encode(), 0o600)
        replace(self.live, payload, self.mode)
        try:
            if self.previous is None:
                self.system('enable')
            self.system('restart')
            self.healthy(self.expected)
        except Exception:
            self.rollback()
            raise

    def rollback(self):
        journal = self.backup / 'target'
        if not journal.exists():
            self.preflight()
            return
        require(journal.read_text() == self.expected and not self.live.is_symlink(),
                'unrelated rollback slot')
        current = digest(self.live) if self.live.exists() else None
        require(current in (self.expected, self.previous), 'refusing to overwrite drift')
        if current == self.previous and self.expected != self.previous:
            if self.previous is not None:
                self.healthy(self.previous)
                return
            if self.state() == ('inactive', 'disabled'):
                return
        if self.previous is None:
            self.system('stop')
            self.system('disable')
            self.live.unlink(missing_ok=True)
            require(self.state() == ('inactive', 'disabled') and not self.live.exists(),
                    'initial state not restored')
        else:
            saved = self.backup / self.name
            require(digest(saved) == self.previous, 'backup corrupted')
            replace(self.live, saved.read_bytes(), self.mode)
            self.system('restart')
            self.healthy(self.previous)


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('action', choices=['preflight', 'apply', 'rollback', 'external'])
    parser.add_argument('target', choices=TARGETS)
    args = parser.parse_args()
    revision = Path('revision.txt').read_text().strip()
    node = inventory(Path(os.environ['DESK_PLAN']), revision)[args.target]
    if args.action == 'external':
        ready(args.target == 'signal', node['address'])
    else:
        import fcntl
        require(os.environ['NODE_NAME'] == 'poolaidesk-' + args.target, 'wrong agent')
        build = os.environ['BUILD_NUMBER']
        require(re.fullmatch('[1-9][0-9]*', build), 'invalid build')
        deployment = Deployment(args.target, node, revision + '-' + build)
        with (deployment.backup.parent / '.lock').open('a') as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            getattr(deployment, args.action)()
    print(args.target, args.action, revision, 'OK')
