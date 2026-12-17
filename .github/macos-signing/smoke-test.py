#!/usr/bin/env python3
"""Exercise the release signer on disposable applications before compiling the app."""
from pathlib import Path
import os
import hashlib
import plistlib
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parent
IDENTIFIER = 'chat.poolai.desk'
REQUIREMENT = ('identifier "chat.poolai.desk" and certificate root = '
               'H"075697061ac7bee3fe9e52522bb88ba9a6074ded"')


def command(args, success=True):
    result = subprocess.run([str(x) for x in args], capture_output=True, text=True)
    if (result.returncode == 0) != success:
        raise RuntimeError(result.stdout + result.stderr)
    return result.stdout + result.stderr


def settings():
    result = []
    for args in (['list-keychains', '-d', 'user'], ['default-keychain', '-d', 'user'],
                 ['dump-trust-settings'], ['dump-trust-settings', '-d'], ['dump-trust-settings', '-s']):
        probe = subprocess.run(['/usr/bin/security', *args], capture_output=True)
        result.append((probe.returncode, hashlib.sha256(probe.stdout + probe.stderr).hexdigest()))
    return tuple(result)


def main():
    if sys.platform != 'darwin':
        raise RuntimeError('Run signing acceptance on a macOS build worker')
    if not all(os.environ.get(n) for n in (
            'POOLAIDESK_MAC_SIGNING_P12', 'POOLAIDESK_MAC_SIGNING_PASSWORD')):
        raise RuntimeError('Missing release signing bindings')
    before = settings()
    with tempfile.TemporaryDirectory(prefix='poolai-signing-smoke-') as folder:
        work = Path(folder)
        applications = []
        for version in (1, 2):
            app = work / str(version) / 'PoolAIDesk.app'
            binary = app / 'Contents/MacOS/PoolAIDesk'
            binary.parent.mkdir(parents=True)
            (app / 'Contents/Info.plist').write_bytes(plistlib.dumps({
                'CFBundleIdentifier': IDENTIFIER, 'CFBundleExecutable': 'PoolAIDesk',
                'CFBundleName': 'PoolAIDesk', 'CFBundlePackageType': 'APPL',
                'CFBundleVersion': str(version)}))
            source = work / ('fixture' + str(version) + '.c')
            source.write_text('int main(void) { return ' + str(version) + '; }')
            command(['/usr/bin/clang', source, '-o', binary])
            command(['/usr/bin/codesign', '--force', '--sign', '-',
                     '--identifier', IDENTIFIER, app])
            command(['/usr/bin/codesign', '--verify', '--strict',
                     '-R', '=' + REQUIREMENT, app], success=False)
            command([sys.executable, ROOT / 'sign-release.py', app])
            command([sys.executable, ROOT / 'scripts/stable-signing.py', 'verify',
                     '--identifier', IDENTIFIER, app])
            description = command(['/usr/bin/codesign', '-d', '-r-', app])
            actual = re.search(r'^designated => (.+)$', description, re.M)
            if not actual or actual[1] != REQUIREMENT:
                raise RuntimeError('Release identity requirement changed')
            applications.append(app)
        if (applications[0] / 'Contents/MacOS/PoolAIDesk').read_bytes() == (
                applications[1] / 'Contents/MacOS/PoolAIDesk').read_bytes():
            raise RuntimeError('Cross-version signing fixture is not distinct')
        tampered = work / 'tampered.app'
        shutil.copytree(applications[0], tampered)
        binary = tampered / 'Contents/MacOS/PoolAIDesk'
        data = bytearray(binary.read_bytes())
        data[min(4096, len(data) // 2)] ^= 1
        binary.write_bytes(data)
        command(['/usr/bin/codesign', '--verify', '--strict',
                 '-R', '=' + REQUIREMENT, tampered], success=False)
        if settings() != before:
            raise RuntimeError('Signing changed default/search keychain settings')
    print('MAC_SIGNING_TWO_VERSIONS_PINNED_DR_TAMPER_AND_CLEANUP_PASS')


if __name__ == '__main__':
    main()
