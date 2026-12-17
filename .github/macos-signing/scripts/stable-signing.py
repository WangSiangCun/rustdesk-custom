#!/usr/bin/python3
"""Pinned self-signed identity for isolated macOS builds; no trust/TCC changes.
Secrets are read from files. Never run with shell xtrace around secret expansion.
This signs one code object at a time. Sign nested code inside-out in the packager.
"""
import argparse
import hashlib
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

PIN_SHA256 = '0c0f64a5c7082613251cb89fad2f050011cc57fac5094e5a4444f21dd7d54444'
PIN_SHA1 = '075697061AC7BEE3FE9E52522BB88BA9A6074DED'
ROOT = Path(__file__).resolve().parents[1]
SECRETS = []
os.umask(0o077)


def run(args):
    args = [str(x) for x in args]
    result = subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    out = result.stdout
    for secret in SECRETS:
        out = out.replace(secret, '<redacted>')
    if out:
        print(out, end='', flush=True)
    if result.returncode:
        raise RuntimeError(f'{Path(args[0]).name} exited {result.returncode}')
    return result.stdout


def password(file):
    path = Path(file).resolve(strict=True)
    if path.stat().st_mode & 0o077:
        raise ValueError('Password file must have mode 600 or stricter')
    value = path.read_text().rstrip('\n')
    if not value or '\n' in value or '\0' in value:
        raise ValueError('Password file must contain one nonempty line')
    SECRETS.append(value)
    return value


def assert_public_cert():
    if hashlib.sha256((ROOT / 'public/identity.cer').read_bytes()).hexdigest() != PIN_SHA256:
        raise ValueError('Public certificate does not match pinned SHA256')


def marker(kc):
    return Path(str(kc) + '.poolai-owned')


def existing_owned(kc):
    if not kc.is_file() or not marker(kc).is_file() or marker(kc).read_text().strip() != PIN_SHA256:
        raise ValueError('Refusing keychain without matching ownership marker')


def keychain_snapshot():
    return tuple(subprocess.check_output(['/usr/bin/security', *args]) for args in (
        ['list-keychains', '-d', 'user'], ['default-keychain', '-d', 'user']))


def do_import(args):
    kc = Path(args.keychain).expanduser().resolve()
    if kc.suffix != '.keychain-db' or kc.exists() or marker(kc).exists():
        raise ValueError('Use a NEW absolute .keychain-db path in a restricted directory')
    if kc.parent.stat().st_mode & 0o077:
        raise ValueError('Keychain directory must have mode 700 or stricter')
    p12 = Path(args.p12).resolve(strict=True)
    if p12.stat().st_mode & 0o077:
        raise ValueError('PKCS12 file must have mode 600 or stricter')
    kp = password(args.keychain_password_file)
    pp = password(args.p12_password_file)
    before = keychain_snapshot()
    made = False
    try:
        run(['/usr/bin/security', 'create-keychain', '-p', kp, kc])
        made = True
        marker(kc).write_text(PIN_SHA256 + '\n')
        run(['/usr/bin/security', 'unlock-keychain', '-p', kp, kc])
        run(['/usr/bin/security', 'set-keychain-settings', '-lut', '21600', kc])
        run(['/usr/bin/security', 'import', p12, '-k', kc, '-P', pp, '-T', '/usr/bin/codesign'])
        # This keychain is new and contains only the imported build identity.
        run(['/usr/bin/security', 'set-key-partition-list', '-S', 'apple-tool:,apple:,codesign:', '-s', '-k', kp, kc])
        identities = run(['/usr/bin/security', 'find-identity', '-p', 'codesigning', kc])
        if PIN_SHA1 not in identities.upper():
            raise ValueError('Imported identity does not contain the pinned signing certificate')
        if before != keychain_snapshot():
            raise ValueError('Unexpected change to keychain search/default settings')
    except BaseException:
        if made:
            run(['/usr/bin/security', 'delete-keychain', kc])
            marker(kc).unlink(missing_ok=True)
        raise
    print('Imported pinned build identity into isolated keychain; user settings unchanged.')


def requirement(identifier):
    if not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9._-]+', identifier):
        raise ValueError('Unsupported signing identifier')
    # This is codesign\'s observed default DR, with only its identifier substituted.
    template = (ROOT / 'public/stable.req').read_text().strip()
    expected = 'identifier "com.poolai.signing-isolation-test" and certificate root = H"' + PIN_SHA1.lower() + '"'
    if template != expected:
        raise ValueError('Default-DR template changed unexpectedly')
    return template.replace('"com.poolai.signing-isolation-test"', '"' + identifier + '"')


def verify(target, identifier):
    assert_public_cert()
    req = requirement(identifier)
    run(['/usr/bin/codesign', '--verify', '--all-architectures', '--strict', '--verbose=4', '-R', '=' + req, target])
    # Independently pin the full DER certificate using SHA256. DR certificate hashes
    # use the macOS requirement language\'s SHA1 syntax; code pages use SHA256.
    work = ROOT / 'work'
    work.mkdir(mode=0o700, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='verify-', dir=work) as tmp:
        prefix = str(Path(tmp) / 'cert-')
        run(['/usr/bin/codesign', '--display', '--extract-certificates=' + prefix, target])
        actual = hashlib.sha256(Path(prefix + '0').read_bytes()).hexdigest()
        if actual != PIN_SHA256:
            raise ValueError('Embedded leaf certificate SHA256 mismatch')
    print('PASS: signature, pinned default DR, and certificate SHA256')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    subs = parser.add_subparsers(dest='action', required=True)
    imp = subs.add_parser('import')
    for name in ('keychain', 'keychain-password-file', 'p12', 'p12-password-file'):
        imp.add_argument('--' + name, required=True)
    sign = subs.add_parser('sign')
    sign.add_argument('--keychain', required=True)
    sign.add_argument('--identifier', required=True)
    sign.add_argument('--entitlements')
    sign.add_argument('--runtime', action='store_true')
    sign.add_argument('target')
    check = subs.add_parser('verify')
    check.add_argument('--identifier', required=True)
    check.add_argument('target')
    clean = subs.add_parser('cleanup')
    clean.add_argument('--keychain', required=True)
    args = parser.parse_args()
    assert_public_cert()
    if args.action == 'import':
        do_import(args)
    elif args.action == 'cleanup':
        kc = Path(args.keychain).resolve()
        existing_owned(kc)
        run(['/usr/bin/security', 'delete-keychain', kc])
        marker(kc).unlink()
    elif args.action == 'sign':
        kc = Path(args.keychain).resolve()
        existing_owned(kc)
        requirement(args.identifier)
        target = Path(args.target).resolve(strict=True)
        if target == Path('/Applications') or Path('/Applications') in target.parents:
            raise ValueError('Use a staged build; refusing installed /Applications targets')
        cmd = ['/usr/bin/codesign', '--force', '--sign', PIN_SHA1, '--keychain', kc,
               '--timestamp=none', '--identifier', args.identifier]
        if args.entitlements:
            cmd += ['--entitlements', str(Path(args.entitlements).resolve(strict=True))]
        if args.runtime:
            cmd += ['--options', 'runtime']
        # No --deep, no identifier-only custom DR, no timestamp/notarization requests.
        run(cmd + [str(target)])
        verify(target, args.identifier)
    else:
        verify(Path(args.target).resolve(strict=True), args.identifier)


if __name__ == '__main__':
    try:
        main()
    except Exception as e:
        print(f'ERROR: {e}', file=sys.stderr)
        sys.exit(1)
