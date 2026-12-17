#!/usr/bin/env python3
"""Sign a staged release and restore any isolated hosted-CI signing trust."""
import base64
import os
from pathlib import Path
import hashlib
import plistlib
import secrets
import subprocess
import sys
import tempfile

root = Path(__file__).resolve().parent
signer = root / 'scripts/stable-signing.py'
app_signer = root / 'scripts/sign-staged-app.py'
CERTIFICATE_SHA256 = '0c0f64a5c7082613251cb89fad2f050011cc57fac5094e5a4444f21dd7d54444'
CERTIFICATE_SHA1 = '075697061AC7BEE3FE9E52522BB88BA9A6074DED'


def user_trust(folder):
    target = folder / 'trust-settings.plist'
    target.unlink(missing_ok=True)
    result = subprocess.run(['/usr/bin/security', 'trust-settings-export', str(target)],
                            capture_output=True, text=True, timeout=30)
    if result.returncode == 0:
        return plistlib.loads(target.read_bytes()).get('trustList', {})
    if 'No Trust Settings' in result.stderr or '-25263' in result.stderr:
        return {}
    raise RuntimeError('Cannot inspect signing-worker trust settings: ' + result.stderr)


def main():
    app = Path(sys.argv[1]).resolve(strict=True)
    encoded = os.environ.pop('POOLAIDESK_MAC_SIGNING_P12')
    password = os.environ.pop('POOLAIDESK_MAC_SIGNING_PASSWORD')
    if not encoded or not password:
        raise ValueError('Missing stable macOS signing credentials')
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix='poolai-signing-') as temporary:
        folder = Path(temporary)
        kc = folder / 'release.keychain-db'
        p12 = folder / 'identity.p12'
        pp = folder / 'identity-password'
        kp = folder / 'keychain-password'
        p12.write_bytes(base64.b64decode(encoded, validate=True))
        pp.write_text(password)
        kp.write_text(secrets.token_urlsafe(32))
        owns_trust = False
        before_trust = None
        certificate = root / 'public/identity.cer'
        try:
            subprocess.run([sys.executable, str(signer), 'import', '--keychain', str(kc),
                            '--keychain-password-file', str(kp), '--p12', str(p12),
                            '--p12-password-file', str(pp)], check=True)
            identities = subprocess.check_output([
                '/usr/bin/security', 'find-identity', '-v', '-p', 'codesigning', str(kc)],
                text=True)
            if CERTIFICATE_SHA1 not in identities.upper():
                # Only disposable hosted CI may temporarily trust this one code signer.
                # Installed applications and personal Macs never execute this branch.
                if not (os.environ.get('GITHUB_ACTIONS') == 'true'
                        and os.environ.get('RUNNER_ENVIRONMENT') == 'github-hosted'
                        and os.environ.get('RUNNER_OS') == 'macOS'
                        and os.environ.get('GITHUB_REPOSITORY') == 'WangSiangCun/rustdesk-custom'):
                    raise RuntimeError('Pinned identity is not valid in this keychain; no local trust changes made')
                if hashlib.sha256(certificate.read_bytes()).hexdigest() != CERTIFICATE_SHA256:
                    raise RuntimeError('Signing trust certificate fingerprint mismatch')
                before_trust = user_trust(folder)
                if CERTIFICATE_SHA1 in {str(k).upper() for k in before_trust}:
                    raise RuntimeError('Existing trust entry must not be overwritten')
                owns_trust = True
                subprocess.run(['/usr/bin/security', 'add-trusted-cert', '-r', 'trustRoot',
                                '-p', 'codeSign', '-k', str(kc), str(certificate)],
                               check=True, timeout=30)
                identities = subprocess.check_output([
                    '/usr/bin/security', 'find-identity', '-v', '-p', 'codesigning', str(kc)],
                    text=True)
                if CERTIFICATE_SHA1 not in identities.upper():
                    raise RuntimeError('Hosted worker still cannot resolve the pinned signing identity')
                print('HOSTED_CI_PINNED_CODESIGN_TRUST_READY')
            subprocess.run([sys.executable, str(app_signer), '--keychain', str(kc),
                            '--report', str(folder / 'report.json'), str(app)], check=True)
        finally:
            try:
                if owns_trust:
                    subprocess.run(['/usr/bin/security', 'remove-trusted-cert', str(certificate)],
                                   check=True, timeout=30)
                    if user_trust(folder) != before_trust:
                        raise RuntimeError('Hosted worker trust settings were not restored')
                    print('HOSTED_CI_CODESIGN_TRUST_RESTORED')
            finally:
                if Path(str(kc) + '.poolai-owned').exists():
                    subprocess.run([sys.executable, str(signer), 'cleanup', '--keychain', str(kc)], check=True)
        subprocess.run([sys.executable, str(signer), 'verify', '--identifier', 'chat.poolai.desk', str(app)], check=True)


if __name__ == '__main__':
    main()
