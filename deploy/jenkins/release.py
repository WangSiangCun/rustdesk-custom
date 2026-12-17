"""Assemble the four-platform catalog; reject mismatched or incomplete packages."""
import datetime
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys
import zipfile
from ipa import package

CERT = 'a67caacb4517ca130a383e43259eb10ea8842d3e57be077addc670fe72910793'
SUFFIX = {'windows': ('x86_64', 'windows-x86_64.exe'), 'macos': ('aarch64', 'macos-aarch64.dmg'),
          'android': ('universal', 'universal.apk'), 'ios': ('aarch64', 'ios-aarch64-unsigned.ipa')}


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def digest(file):
    with file.open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


def check_android(apk, version, code):
    sdk = Path(os.environ['ANDROID_BUILD_TOOLS'])
    def capture(tool, *args):
        return subprocess.check_output([sdk / tool, *args, apk], text=True, encoding='utf8', errors='replace')
    text = capture('aapt', 'dump', 'badging')
    require(f"package: name='online.poolai.desk' versionCode='{code}' versionName='{version}'" in text
            and "application-label:'PoolAIDesk'" in text, 'Android identity')
    capture('zipalign', '-c', '-P', '16', '4')
    sign = capture('apksigner.bat' if os.name == 'nt' else 'apksigner', 'verify', '--verbose', '--print-certs')
    require(re.findall(r'Signer #\d+ certificate SHA-256 digest: ([a-f0-9]+)', sign) == [CERT], 'wrong signer')
    for scheme in (1, 2, 3):
        require(re.search(fr'Verified using v{scheme} scheme .*: true', sign), 'signature scheme')
    with zipfile.ZipFile(apk) as z:
        require(z.testzip() is None, 'APK integrity')
        for lib in ['librustdesk.so', 'libapp.so', 'libflutter.so', 'libc++_shared.so']:
            abis = {n.split('/')[1] for n in z.namelist() if n.startswith('lib/') and n.endswith('/' + lib)}
            require(abis == {'arm64-v8a','armeabi-v7a','x86_64'}, 'APK ABI')


def assemble(folder, version, code, notes):
    require(re.fullmatch(r'\d+\.\d+\.\d+', version) and int(code) > 0, 'version')
    tag = 'poolai-v' + version
    require(notes and version in notes[0] and str(code) in notes[0], 'release notes')
    require(all(line.strip() and '??' not in line and '\ufffd' not in line for line in notes)
            and any(re.search(r'[\u4e00-\u9fff]', line) for line in notes), 'corrupt release notes')
    data = dict(id=tag, version=version, channel='stable', title='PoolAIDesk ' + version, notes=notes,
                published_at=datetime.datetime.fromtimestamp(int(os.environ['SOURCE_DATE_EPOCH']), datetime.timezone.utc).isoformat() if 'SOURCE_DATE_EPOCH' in os.environ else datetime.datetime.now(datetime.timezone.utc).isoformat(), artifacts=[])
    for platform, (arch, suffix) in SUFFIX.items():
        file = folder / f'PoolAIDesk-{version}-{suffix}'
        require(file.is_file() and not file.is_symlink() and file.stat().st_size > 512, 'missing ' + platform)
        if platform == 'windows':
            with file.open('rb') as f:
                require(f.read(2) == b'MZ', 'Windows executable')
                f.seek(60)
                f.seek(int.from_bytes(f.read(4), 'little'))
                require(f.read(6) == b'PE\0\0\x64\x86', 'Windows x64')
        if platform == 'macos':
            with file.open('rb') as f:
                f.seek(-512, 2)
                require(f.read(4) == b'koly', 'macOS DMG')
        if platform == 'android':
            check_android(file, version, code)
        item = dict(platform=platform, arch=arch, file_name=file.name, url=f'/downloads/{tag}/{file.name}',
                    size=file.stat().st_size, sha256=digest(file))
        if platform == 'ios':
            with zipfile.ZipFile(file) as z:
                info = plistlib.loads(z.read('Payload/PoolAIDesk.app/Info.plist'))
                require(z.testzip() is None and info['CFBundleIdentifier'] == 'online.poolai.desk'
                        and info['CFBundleVersion'] == str(code) and info['CFBundleShortVersionString'] == version
                        and not any(n.endswith('embedded.mobileprovision') for n in z.namelist()), 'iOS identity')
            item['distribution'] = 'unsigned-ipa'
        data['artifacts'].append(item)
    return data


if __name__ == '__main__':
    folder = Path(sys.argv[1])
    version, code = sys.argv[2:4]
    if sys.argv[4:] == ['ipa']:
        package(folder / 'PoolAIDesk-ios-unsigned.xcarchive.zip',
                folder / f'PoolAIDesk-{version}-ios-aarch64-unsigned.ipa', version, code)
    else:
        notes = Path(__file__).with_name('notes.txt').read_text(encoding='utf8').strip().splitlines()
        doc = assemble(folder, version, code, notes)
        (folder / 'poolai-release.json').write_text(json.dumps(doc, ensure_ascii=False, indent=2), encoding='utf8')
        print('VERIFIED', doc['id'], len(doc['artifacts']))
