#!/usr/bin/env python3
"""Sign a staged release using the fixed CI identity, without modifying user trust."""
import base64
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile

root = Path(__file__).resolve().parent
signer = root / 'scripts/stable-signing.py'
app_signer = root / 'scripts/sign-staged-app.py'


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
        try:
            subprocess.run([sys.executable, str(signer), 'import', '--keychain', str(kc),
                            '--keychain-password-file', str(kp), '--p12', str(p12),
                            '--p12-password-file', str(pp)], check=True)
            subprocess.run([sys.executable, str(app_signer), '--keychain', str(kc),
                            '--report', str(folder / 'report.json'), str(app)], check=True)
        finally:
            if Path(str(kc) + '.poolai-owned').exists():
                subprocess.run([sys.executable, str(signer), 'cleanup', '--keychain', str(kc)], check=True)
        subprocess.run([sys.executable, str(signer), 'verify', '--identifier', 'chat.poolai.desk', str(app)], check=True)


if __name__ == '__main__':
    main()
