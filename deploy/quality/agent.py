"""Linux relay-side responder. UDP/21117 is separate from hbbr TCP/21117."""
import argparse
import socket
import time
from pathlib import Path


def counters(interface):
    with open('/proc/stat', encoding='ascii') as f:
        ticks = list(map(int, f.readline().split()[1:9]))
    root = Path('/sys/class/net') / interface / 'statistics'
    return (time.monotonic(), sum(ticks), ticks[3] + ticks[4],
            int((root / 'rx_bytes').read_text()), int((root / 'tx_bytes').read_text()))


def pressure(old, new, mbps):
    dt, total, idle, rx, tx = (b-a for a, b in zip(old, new))
    if min(dt, total, mbps) <= 0 or min(rx, tx, idle) < 0 or idle > total:
        return None
    cpu = 1 - idle / total
    bandwidth = 8 * max(rx, tx) / dt / (mbps * 1_000_000)
    return min(100, round(100 * max(cpu, bandwidth)))


class Responder:
    def __init__(self):
        self.window = None
        self.counts = {}
        self.total = 0

    def reply(self, payload, ip, now, load):
        if (load is None or len(payload) != 22 or payload[:4] != b'PQ01'
                or payload[20] >= 8 or payload[21] != 0):
            return None
        if self.window != int(now):
            self.window = int(now)
            self.total = 0
            self.counts.clear()
        if self.total >= 2000 or self.counts.get(ip, 0) >= 64:
            return None
        self.total += 1
        self.counts[ip] = self.counts.get(ip, 0) + 1
        return payload[:-1] + bytes([load])


def serve(sock, interface, mbps):
    responder = Responder()
    previous = counters(interface)
    load = None
    sock.settimeout(.25)
    while True:
        if time.monotonic() - previous[0] >= 1:
            current = counters(interface)
            load = pressure(previous, current, mbps)
            previous = current
        try:
            data, source = sock.recvfrom(23)
            result = responder.reply(data, source[0], time.monotonic(), load)
            if result is not None:
                sock.sendto(result, source)
        except (socket.timeout, ConnectionError):
            continue


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--interface', required=True)
    parser.add_argument('--mbps', type=int, required=True)
    args = parser.parse_args()
    if args.mbps <= 0 or args.interface not in dict(socket.if_nameindex()).values():
        parser.error('invalid network interface or bandwidth limit')
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as listener:
        listener.bind(('0.0.0.0', 21117))
        serve(listener, args.interface, args.mbps)
