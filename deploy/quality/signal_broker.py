"""Bounded local client for the independently provisioned signal broker on Linux."""
from dataclasses import asdict
import json
import os
import socket
import struct

from container_signal import (Blocked, Configuration, Container, Health, Snapshot,
                              fingerprint, require)


ENDPOINT = '/run/poolaidesk-signal/broker.sock'
MAX_PACKET = 32768


def distinct_fields(pairs):
    fields = dict(pairs)
    require(len(fields) == len(pairs), 'duplicate JSON field')
    return fields


def strict_json(data):
    try:
        return json.loads(data.decode('utf-8'), object_pairs_hook=distinct_fields,
                          parse_constant=reject_constant)
    except (ValueError, RecursionError):
        raise Blocked('invalid JSON document') from None


def reject_constant(_):
    raise Blocked('invalid JSON number')


def exchange(packet):
    # One bounded message each way. Check the peer before sending any plan data.
    require(os.geteuid() != 0 and len(packet) <= MAX_PACKET, 'invalid broker client')
    with socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET) as channel:
        channel.settimeout(6)
        channel.connect(ENDPOINT)
        creds = channel.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12)
        pid, uid, _ = struct.unpack('iII', creds)
        require(uid == 0 and pid > 0, 'unexpected broker identity')
        require(channel.send(packet) == len(packet), 'incomplete broker request')
        data = channel.recv(MAX_PACKET + 1)
        require(0 < len(data) <= MAX_PACKET, 'invalid broker reply length')
        return data


class SignalBroker:
    def __init__(self, job, build, phase, approval_sha=None):
        require(job and phase in ('preflight', 'apply', 'rollback', 'recover'),
                'invalid broker context')
        self.context = dict(schema=1, job=job, build=build, phase=phase, approval_sha=approval_sha)

    def _call(self, run, operation, **fields):
        request = dict(self.context, run=asdict(run), operation=operation, **fields)
        packet = json.dumps(request, allow_nan=False, separators=(',', ':')).encode()
        reply = strict_json(exchange(packet))
        require(type(reply) is dict and set(reply) == {'request', 'result'} and
                reply['request'] == fingerprint(request), 'unrelated broker response')
        return reply['result']

    def read(self, run):
        result = self._call(run, 'read')
        for key in ('original', 'candidate'):
            row = result[key]
            if row is not None:
                row['config'] = Configuration(**row['config'])
                result[key] = Container(**row)
        return Snapshot(**result)

    def change(self, run, action, expected):
        result = self._call(run, 'change', action=action, expected=asdict(expected))
        require(result is True, 'unconfirmed broker action')

    def healthy(self, run, expected, container_id):
        return Health(**self._call(run, 'healthy', expected=asdict(expected), id=container_id))
