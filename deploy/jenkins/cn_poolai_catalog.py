"""Immutable packages and an atomic, persistent release catalog, independent of site HTML."""
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import tempfile
from urllib.parse import urlparse


def digest(path):
    with Path(path).open('rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()


def validate(data):
    assert data.get('schema_version') == 1 and isinstance(data.get('releases'), list)
    seen = set()
    for release in data['releases']:
        identifier = release['id']
        assert re.fullmatch(r'[a-zA-Z0-9._-]{1,100}', identifier) and identifier not in seen
        seen.add(identifier)
        assert re.fullmatch(r'\d+\.\d+\.\d+(?:[+-][a-zA-Z0-9.-]+)?', release['version'])
        assert release['channel'] in ('stable', 'preview')
        from datetime import datetime
        datetime.fromisoformat(release['published_at'].replace('Z', '+00:00'))
        assert isinstance(release['notes'], list) and all(isinstance(note, str) and len(note) <= 20000 for note in release['notes'])
        assert release['notes'] and isinstance(release['artifacts'], list) and release['artifacts']
        selectors = set()
        for artifact in release['artifacts']:
            assert artifact['platform'] in ('windows', 'macos', 'android', 'ios')
            selector = (artifact['platform'], artifact['arch'])
            assert selector not in selectors
            selectors.add(selector)
            if artifact.get('distribution') in ('app-store', 'testflight'):
                url = urlparse(artifact['url'])
                assert artifact['platform'] == 'ios' and url.scheme == 'https'
                host = 'apps.apple.com' if artifact['distribution'] == 'app-store' else 'testflight.apple.com'
                assert url.netloc == host and url.path not in ('', '/')
                continue
            assert re.fullmatch(r'[a-zA-Z0-9._-]+', artifact['file_name'])
            assert artifact['url'] == '/downloads/' + identifier + '/' + artifact['file_name']
            assert re.fullmatch(r'[a-f0-9]{64}', artifact['sha256'])
            assert type(artifact['size']) is int and 0 < artifact['size'] < 1024**3
            if artifact['platform'] == 'ios':
                assert artifact.get('distribution') == 'unsigned-ipa', 'iOS IPA requires explicit self-signing distribution'
                assert artifact['arch'] == 'aarch64' and artifact['file_name'] == 'PoolAIDesk-' + release['version'] + '-ios-aarch64-unsigned.ipa'
            else:
                assert artifact.get('distribution') != 'unsigned-ipa', 'Unsigned IPA is iOS only'
    return data


def publish(data, downloads, assets):
    validate(data)
    assets = Path(assets)
    catalog = assets / 'catalog'
    catalog.mkdir(parents=True, exist_ok=True)
    lock = (catalog / 'publish.lock').open('w')
    fcntl.flock(lock, fcntl.LOCK_EX)
    current = catalog / 'current'
    existing = validate(json.loads((current / 'index.json').read_text())) if (current / 'index.json').exists() else {'schema_version': 1, 'releases': []}
    merged = {item['id']: item for item in existing['releases']}
    for release in data['releases']:
        previous = merged.get(release['id'])
        if previous:
            assert previous['artifacts'] == release['artifacts'], 'Published artifacts are immutable: ' + release['id']
        for artifact in release['artifacts']:
            if artifact.get('distribution') in ('app-store', 'testflight'):
                continue
            target = assets / 'packages' / release['id'] / artifact['file_name']
            if target.exists():
                assert target.stat().st_size == artifact['size'] and digest(target) == artifact['sha256']
                continue
            source = Path(downloads) / release['id'] / artifact['file_name']
            assert source.stat().st_size == artifact['size'] and digest(source) == artifact['sha256'], artifact['file_name']
            target.parent.mkdir(parents=True, exist_ok=True)
            temporary = target.with_name(target.name + '.incoming')
            shutil.copyfile(source, temporary)
            temporary.chmod(0o644)
            os.replace(temporary, target)
        merged[release['id']] = release
    result = {'schema_version': 1, 'releases': sorted(merged.values(), key=lambda item: item['published_at'], reverse=True)}
    content = (json.dumps(result, ensure_ascii=False, sort_keys=True, indent=2) + '\n').encode()
    identifier = hashlib.sha256(content).hexdigest()[:20]
    snapshot = catalog / 'snapshots' / identifier
    if not snapshot.exists():
        snapshot.mkdir(parents=True)
        (snapshot / 'index.json').write_bytes(content)
    temporary = catalog / 'current.next'
    temporary.unlink(missing_ok=True)
    temporary.symlink_to('snapshots/' + identifier)
    os.replace(temporary, current)
    print('CATALOG_PUBLISHED', 'versions=' + str(len(merged)), 'snapshot=' + identifier, flush=True)
    return result
