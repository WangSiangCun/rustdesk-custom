"""Repackage only the verified device payload, preserving executable flags."""
import plistlib
import stat
import struct
import zipfile


def package(source, target, version, code):
    if not __debug__:
        raise RuntimeError('Archive validation requires assertions')
    with zipfile.ZipFile(source) as archive:
        assert archive.testzip() is None
        info_name, = [n for n in archive.namelist() if n.endswith('/Products/Applications/Runner.app/Info.plist')]
        assert len(archive.namelist()) == len(set(archive.namelist()))
        assert not any('..' in n.split('/') or '\\' in n for n in archive.namelist())
        prefix = info_name[:-len('Info.plist')]
        info = plistlib.loads(archive.read(info_name))
        assert (info['CFBundleIdentifier'], info['CFBundleShortVersionString'], info['CFBundleVersion']) == ('online.poolai.desk', version, str(code))
        assert info['DTPlatformName'] == 'iphoneos' and info['MinimumOSVersion'] == '15.0'
        assert not any(n.startswith(prefix) and n.endswith('embedded.mobileprovision') for n in archive.namelist())
        binary = archive.read(prefix + info['CFBundleExecutable'])
        assert struct.unpack_from('<II', binary) == (0xfeedfacf, 0x0100000c), 'Expected arm64 device binary'
        count, offset, platform = struct.unpack_from('<I', binary, 16)[0], 32, None
        for _ in range(count):
            command, length = struct.unpack_from('<II', binary, offset)
            assert length >= 8
            if command == 0x32:
                platform = struct.unpack_from('<I', binary, offset + 8)[0]
            offset += length
        assert platform == 2, 'Not an iOS device Mach-O'
        sources = [item for item in archive.infolist() if item.filename.startswith(prefix)]
        with zipfile.ZipFile(target, 'w', compression=zipfile.ZIP_DEFLATED, compresslevel=6) as ipa:
            for item in sources:
                name = 'Payload/PoolAIDesk.app/' + item.filename[len(prefix):]
                entry = zipfile.ZipInfo(name, item.date_time)
                entry.create_system = 3
                entry.external_attr = item.external_attr
                entry.compress_type = zipfile.ZIP_DEFLATED
                if item.filename == prefix + info['CFBundleExecutable']:
                    entry.external_attr = (stat.S_IFREG | 0o755) << 16
                ipa.writestr(entry, archive.read(item))
        with zipfile.ZipFile(target) as ipa:
            assert ipa.testzip() is None
            assert all(n.startswith('Payload/PoolAIDesk.app/') for n in ipa.namelist())
            assert len(ipa.infolist()) == len(sources)
            for item in sources:
                assert ipa.read('Payload/PoolAIDesk.app/' + item.filename[len(prefix):]) == archive.read(item), item.filename
            assert (ipa.getinfo('Payload/PoolAIDesk.app/' + info['CFBundleExecutable']).external_attr >> 16) & 0o111 == 0o111
