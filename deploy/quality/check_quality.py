"""Bounded readiness check; only a live external check counts for rollout."""
import argparse
import ipaddress
import secrets
import socket
import time


def check(sock):
    nonce = b'PQ01' + secrets.token_bytes(16)
    start = time.monotonic()
    sent = {}
    received = {}
    for index in range(8):
        sent[index] = time.monotonic()
        sock.send(nonce + bytes([index, 0]))
        deadline = start + (0.36 if index == 7 else (index + 1) * 0.012)
        while len(received) < 8:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                break
            sock.settimeout(remaining)
            try:
                data = sock.recv(23)
            except socket.timeout:
                break
            if len(data) != 22 or data[:20] != nonce or data[21] > 100:
                continue
            seq = data[20]
            if seq in sent and seq not in received:
                received[seq] = (round(1000 * (time.monotonic() - sent[seq]), 2), data[21])
    return received


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('address', type=ipaddress.IPv4Address)
    args = parser.parse_args()
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as client:
        client.connect((str(args.address), 21117))
        samples = check(client)
    print('replies={}/8 rtt_ms_and_load={}'.format(len(samples), samples))
    raise SystemExit(0 if len(samples) == 8 else 1)
