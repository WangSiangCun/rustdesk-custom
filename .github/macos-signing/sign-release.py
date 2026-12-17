#!/usr/bin/env python3
"""Sign with the fixed P12 in process memory; no keychain or trust changes."""
import base64
import os
from pathlib import Path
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
        p12 = folder / 'identity.p12'
        pp = folder / 'identity-password'
        p12.write_bytes(base64.b64decode(encoded, validate=True))
        pp.write_text(password)
        subprocess.run([sys.executable, str(app_signer), '--p12', str(p12),
                        '--p12-password-file', str(pp), '--report', str(folder / 'report.json'),
                        str(app)], check=True)
        subprocess.run([sys.executable, str(signer), 'verify', '--identifier', 'chat.poolai.desk', str(app)], check=True)


if __name__ == '__main__':
    main()
