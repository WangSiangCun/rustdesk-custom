"""Set the iOS candidate identity without changing ordinary RustDesk builds."""
import argparse
from pathlib import Path
import plistlib

BUNDLE = 'online.poolai.desk'
NAME = 'PoolAIDesk'


def prepare():
    ios = Path('flutter/ios')
    project = ios / 'Runner.xcodeproj/project.pbxproj'
    text = project.read_text()
    for key, previous, new in [('PRODUCT_BUNDLE_IDENTIFIER', 'com.carriez.flutterHbb', BUNDLE),
                               ('DEVELOPMENT_TEAM', 'HZF9JMC8YN', '""')]:
        old = f'{key} = {previous};'
        if text.count(old) != 3:
            raise ValueError(f'Review upstream {key} settings')
        text = text.replace(old, f'{key} = {new};')
    info = ios / 'Runner/Info.plist'
    data = plistlib.loads(info.read_bytes())
    data['CFBundleName'] = data['CFBundleDisplayName'] = NAME
    # Avoid taking over the upstream app's URL scheme.
    data.pop('CFBundleURLTypes', None)
    project.write_text(text)
    info.write_bytes(plistlib.dumps(data, sort_keys=False))


def verify(app):
    data = plistlib.loads((app / 'Info.plist').read_bytes())
    for key, value in [('CFBundleIdentifier', BUNDLE), ('CFBundleName', NAME),
                       ('CFBundleDisplayName', NAME)]:
        if data.get(key) != value:
            raise ValueError(f'Incorrect {key}')
    if not (app / 'Assets.car').is_file() or not data.get('CFBundleIcons'):
        raise ValueError('Missing compiled app icons')
    binary = (app / data['CFBundleExecutable']).read_bytes()
    for marker in (b'poolai-product-name', b'43.153.170.115:21116', b'43.153.170.115:21117'):
        if marker not in binary:
            raise ValueError('Missing embedded PoolAIDesk configuration')
    print(NAME, BUNDLE, data['CFBundleShortVersionString'], data['CFBundleVersion'])


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument('--prepare', action='store_true')
    group.add_argument('--verify', type=Path)
    args = parser.parse_args()
    if args.prepare:
        prepare()
    else:
        verify(args.verify)
