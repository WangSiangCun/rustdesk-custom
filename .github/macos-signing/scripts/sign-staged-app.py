#!/usr/bin/python3
"""Re-sign a staged, already-signed macOS app inside-out with the pinned identity.
Requires adjacent stable-signing.py and its public/ files. Never launches the app.
"""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import plistlib
import re
import subprocess
import tempfile

SPEC = importlib.util.spec_from_file_location(
    'poolai_signer', Path(__file__).with_name('stable-signing.py'))
SIGNER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(SIGNER)
MAGIC = {bytes.fromhex(x) for x in (
    'feedface', 'cefaedfe', 'feedfacf', 'cffaedfe',
    'cafebabe', 'bebafeca', 'cafebabf', 'bfbafeca')}
BUNDLES = {'.app', '.framework', '.xpc', '.appex', '.bundle'}


def capture(args):
    result = subprocess.run([str(x) for x in args], capture_output=True)
    if result.returncode:
        raise RuntimeError(result.stderr.decode(errors='replace'))
    return result


def describe(target):
    result = capture(['/usr/bin/codesign', '-d', '--verbose=4', target])
    text = (result.stdout + result.stderr).decode()
    executable = Path(re.search(r'^Executable=(.+)$', text, re.M)[1]).resolve()
    arches = capture(['/usr/bin/lipo', '-archs', executable]).stdout.decode().split()
    signatures = []
    for arch in arches:
        meta = capture(['/usr/bin/codesign', '-d', '--arch', arch,
                        '--verbose=4', target])
        text = (meta.stdout + meta.stderr).decode()
        ent = capture(['/usr/bin/codesign', '-d', '--arch', arch,
                       '--entitlements', '-', '--xml', target]).stdout.strip()
        signatures.append({
            'arch': arch,
            'identifier': re.search(r'^Identifier=(.+)$', text, re.M)[1],
            'flags': int(re.search(r'flags=0x([0-9a-fA-F]+)', text)[1], 16)
                     & ~0x20002,  # Remove identity-dependent ad hoc/linker flags.
            'runtime': re.findall(r'^Runtime Version=(.+)$', text, re.M),
            'entitlements': plistlib.loads(ent) if ent else None,
        })
    if any({k: v for k, v in s.items() if k != 'arch'} !=
           {k: v for k, v in signatures[0].items() if k != 'arch'}
           for s in signatures[1:]):
        raise ValueError('Per-architecture signing metadata differs: ' + str(target))
    return executable, signatures


def discover(app):
    machos = set()
    bundles = {}
    for directory, dirs, files in os.walk(app, followlinks=False):
        dirs[:] = [n for n in dirs if not (Path(directory) / n).is_symlink()]
        for name in files:
            path = Path(directory) / name
            if not path.is_symlink():
                with path.open('rb') as stream:
                    if stream.read(4) in MAGIC:
                        machos.add(path.resolve())
        path = Path(directory)
        if path.suffix in BUNDLES:
            info = next((p for p in (path / 'Contents/Info.plist',
                                    path / 'Resources/Info.plist',
                                    path / 'Info.plist') if p.is_file()), None)
            if info and plistlib.loads(info.read_bytes()).get('CFBundleExecutable'):
                executable, _ = describe(path)
                bundles[path.resolve()] = executable
    if app not in bundles:
        raise ValueError('Missing signed outer app executable')
    if not set(bundles.values()) <= machos:
        raise ValueError('A bundle executable is missing from the Mach-O inventory')
    targets = set(bundles) | (machos - set(bundles.values()))
    if any(app not in p.parents and p != app for p in targets | machos):
        raise ValueError('A code object resolves outside the staged app')
    return sorted(targets, key=lambda p: (-len(p.parts), str(p)))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--keychain')
    parser.add_argument('--p12')
    parser.add_argument('--p12-password-file')
    parser.add_argument('--report', type=Path, required=True)
    parser.add_argument('app', type=Path)
    args = parser.parse_args()
    app = args.app.resolve(strict=True)
    for installed in (Path('/Applications'), Path.home() / 'Applications',
                      Path('/System/Applications')):
        if app == installed or installed in app.parents:
            raise ValueError('Refusing an installed Applications target')
    if args.report.resolve() == app or app in args.report.resolve().parents:
        raise ValueError('Write the report outside the app bundle')
    memory = bool(args.p12)
    if memory:
        if args.keychain or not args.p12_password_file:
            raise ValueError('Use --p12 with --p12-password-file, without --keychain')
        spec = importlib.util.spec_from_file_location('memory_signer', Path(__file__).with_name('memory-signing.py'))
        native = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(native)
    else:
        if not args.keychain or args.p12_password_file:
            raise ValueError('Use either --keychain or the two P12 options')
        kc = Path(args.keychain).resolve(strict=True)
        SIGNER.existing_owned(kc)
    SIGNER.assert_public_cert()
    targets = discover(app)
    before = {p: describe(p)[1] for p in targets}
    with tempfile.TemporaryDirectory(prefix='poolai-entitlements-') as tmp:
        for index, target in enumerate(targets):
            signature = before[target][0]
            identifier = signature['identifier']
            SIGNER.requirement(identifier)
            command = ['/usr/bin/codesign', '--force', '--sign', SIGNER.PIN_SHA1,
                       '--keychain', args.keychain or '', '--timestamp=none', '--identifier', identifier,
                       '--preserve-metadata=flags,runtime']
            ent = None
            if signature['entitlements'] is not None:
                ent = Path(tmp) / (str(index) + '.plist')
                ent.write_bytes(plistlib.dumps(signature['entitlements']))
                command += ['--entitlements', ent]
            if memory:
                native.sign_object(args.p12, args.p12_password_file, target, identifier,
                                   SIGNER.PIN_SHA256, entitlements=ent, preserve=True)
            else:
                SIGNER.run(command + [target])
            SIGNER.verify(target, identifier)
    objects = []
    for target in targets:
        after = describe(target)[1]
        if before[target] != after:
            raise ValueError('Signing metadata changed: ' + str(target))
        SIGNER.verify(target, before[target][0]['identifier'])
        objects.append({'path': str(target.relative_to(app)),
                        'signatures': after, 'verification': 'passed'})
    # --deep is used only to verify the final nested structure, never to sign.
    SIGNER.run(['/usr/bin/codesign', '--verify', '--deep', '--all-architectures',
                '--strict', '--verbose=4', app])
    args.report.write_text(json.dumps({'app': str(app), 'objects': objects,
        'certificate_sha256': SIGNER.PIN_SHA256,
        'metadata_preserved': True, 'deep_strict_verification': 'passed'}, indent=2) + '\n')
    print('PASS: %d code objects; original metadata preserved' % len(targets))


if __name__ == '__main__':
    main()
