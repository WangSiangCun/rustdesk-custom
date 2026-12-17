#!/usr/bin/env python3
"""CI diagnostic: original isolated lookup vs memory identity; no trust/list writes."""
import argparse
import base64
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import secrets
import subprocess
import tempfile
from types import SimpleNamespace

def module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    result = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(result)
    return result

def host_state():
    state = {}
    for key, args in {
        'search': ['list-keychains', '-d', 'user'],
        'default': ['default-keychain', '-d', 'user'],
        'user_trust': ['dump-trust-settings'],
        'admin_trust': ['dump-trust-settings', '-d'],
        'system_trust': ['dump-trust-settings', '-s'],
    }.items():
        completed = subprocess.run(['/usr/bin/security', *args], capture_output=True)
        state[key] = [completed.returncode, hashlib.sha256(completed.stdout + completed.stderr).hexdigest()]
    return state

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--signing-root', type=Path, required=True)
    parser.add_argument('--workdir', type=Path, required=True)
    parser.add_argument('--report', type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    signer = module('signer', args.signing_root / 'scripts/stable-signing.py')
    native = module('native', args.signing_root / 'scripts/memory-signing.py')
    signer.assert_public_cert()
    encoded = os.environ.pop('POOLAIDESK_MAC_SIGNING_P12')
    password = os.environ.pop('POOLAIDESK_MAC_SIGNING_PASSWORD')
    result = {'before': host_state(), 'baseline': None, 'memory': None}
    try:
        with tempfile.TemporaryDirectory(prefix='identity-preflight-', dir=args.workdir) as directory:
            folder = Path(directory)
            p12, pp, kp, kc = [folder / name for name in ('identity.p12', 'p12-password', 'keychain-password', 'probe.keychain-db')]
            p12.write_bytes(base64.b64decode(encoded, validate=True))
            pp.write_text(password)
            kp.write_text(secrets.token_urlsafe(32))
            binaries = []
            for version in (1, 2):
                source = folder / ('probe%d.c' % version)
                target = folder / ('probe%d' % version)
                source.write_text('int main(void) { return %d; }\n' % version)
                signer.run(['/usr/bin/xcrun', 'clang', source, '-o', target])
                binaries.append(target)
            try:
                signer.do_import(SimpleNamespace(keychain=str(kc), keychain_password_file=str(kp), p12=str(p12), p12_password_file=str(pp)))
                try:
                    signer.run(['/usr/bin/codesign', '--force', '--sign', signer.PIN_SHA1, '--keychain', kc, '--timestamp=none', '--identifier', 'com.poolai.signing-isolation-test', binaries[0]])
                    signer.verify(binaries[0], 'com.poolai.signing-isolation-test')
                    result['baseline'] = 'passed'
                except Exception as error:
                    result['baseline'] = str(error)
            finally:
                if signer.marker(kc).exists():
                    signer.run(['/usr/bin/security', 'delete-keychain', kc])
                    signer.marker(kc).unlink()
            for target in binaries:
                native.sign_object(p12, pp, target, 'com.poolai.signing-isolation-test', signer.PIN_SHA256)
                signer.verify(target, 'com.poolai.signing-isolation-test')
            for a, b in ((binaries[0], binaries[1]), (binaries[1], binaries[0])):
                output = subprocess.run(['/usr/bin/codesign', '-d', '-r-', a], capture_output=True, text=True, check=True)
                requirement = next(line[len('designated => '):] for line in (output.stdout + output.stderr).splitlines() if line.startswith('designated => '))
                signer.run(['/usr/bin/codesign', '--verify', '--all-architectures', '--strict', '-R', '=' + requirement, b])
            before = hashlib.sha256(binaries[0].read_bytes()).hexdigest()
            try:
                native.sign_object(p12, pp, binaries[0], 'com.poolai.signing-isolation-test', '00' * 32)
            except ValueError:
                result['wrong_pin_rejected_before_write'] = hashlib.sha256(binaries[0].read_bytes()).hexdigest() == before
            else:
                raise RuntimeError('Wrong pin unexpectedly accepted')
            result['memory'] = 'two byte-distinct versions signed, mutual DR and DER pin verified'
            result['binary_hashes'] = [hashlib.sha256(b.read_bytes()).hexdigest() for b in binaries]
    finally:
        result['after'] = host_state()
        result['host_state_unchanged'] = result['before'] == result['after']
        args.report.write_text(json.dumps(result, indent=2) + '\n')
        print(json.dumps(result, indent=2))
    if not result.get('host_state_unchanged') or not result.get('wrong_pin_rejected_before_write'):
        raise RuntimeError('Preflight invariant failed')

if __name__ == '__main__':
    main()
