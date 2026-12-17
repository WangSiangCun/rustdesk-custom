#!/usr/bin/env python3
"""Import published PoolAIDesk releases; preserve the previous catalog on any failure."""
import json
from pathlib import Path
import re
import tempfile
from urllib.parse import quote
from urllib.request import Request, urlopen

from poolai_catalog import digest, publish, validate

REPOSITORY = 'WangSiangCun/rustdesk-custom'
ASSETS = Path('/opt/poolai-sub2api/production/nginx-assets/poolai-website')


def infer_release(release):
    version = release['tag_name'].removeprefix('poolai-').removeprefix('v')
    assert re.fullmatch(r'\d+\.\d+\.\d+(?:[+-][a-zA-Z0-9.-]+)?', version)
    assert release.get('body', '').strip(), 'Published client versions require real release notes'
    artifacts = []
    pattern = re.compile(r'^PoolAIDesk-(.+?)-(windows|macos|android)-(x86_64|aarch64|armv7|arm64-v8a|armeabi-v7a)\.(exe|dmg|apk)$')
    for asset in release['assets']:
        match = pattern.fullmatch(asset['name'])
        if match:
            file_version, platform, arch, extension = match.groups()
        else:
            universal = re.fullmatch(r'PoolAIDesk-(.+?)-(?:android-)?universal\.apk', asset['name'])
            if not universal:
                continue
            file_version, platform, arch, extension = universal.group(1), 'android', 'universal', 'apk'
        assert file_version in (version, version.split('-')[0]), 'Asset version differs from release'
        assert extension == {'windows':'exe','macos':'dmg','android':'apk'}[platform]
        arch = {'arm64-v8a':'aarch64','armeabi-v7a':'armv7'}.get(arch, arch)
        digest = asset.get('digest') or ''
        assert re.fullmatch(r'sha256:[a-f0-9]{64}', digest), 'GitHub asset digest or explicit manifest required'
        artifacts.append({'platform':platform,'arch':arch,'file_name':asset['name'],'url':'/downloads/'+release['tag_name']+'/'+asset['name'],'size':asset['size'],'sha256':digest.removeprefix('sha256:')})
    assert artifacts, 'No verified PoolAIDesk installer assets'
    return {'id':release['tag_name'],'version':version,'channel':'preview' if release['prerelease'] else 'stable','published_at':release['published_at'],'title':release.get('name') or 'PoolAIDesk '+version,'notes':[release['body'].strip()],'artifacts':artifacts}


def request_json(url):
    request = Request(url, headers={'Accept': 'application/vnd.github+json', 'User-Agent': 'PoolAI-Website-Release-Sync/1'})
    with urlopen(request, timeout=30) as response:
        return json.load(response)


def synchronize(current=None):
    previous = {} if current is None else {item['id']: item for item in validate(current)['releases']}
    releases = []
    for page in range(1, 101):
        batch = request_json(f'https://api.github.com/repos/{REPOSITORY}/releases?per_page=100&page={page}')
        assert isinstance(batch, list)
        releases.extend(batch)
        if len(batch) < 100:
            break
    else:
        raise RuntimeError('Unexpected release count; inspect instead of truncating history')
    imported = []
    with tempfile.TemporaryDirectory(prefix='poolaidesk-release-sync-') as directory:
        downloads = Path(directory)
        for release in releases:
            if release['draft'] or not re.fullmatch(r'(?:poolai-)?v?\d+\.\d+\.\d+(?:[+-][a-zA-Z0-9.-]+)?', release['tag_name']):
                continue
            assets = {asset['name']: asset for asset in release['assets']}
            metadata = assets.get('poolai-release.json')
            if not metadata and not any(name.startswith('PoolAIDesk-') for name in assets):
                continue
            data = request_json(metadata['browser_download_url']) if metadata else infer_release(release)
            validate({'schema_version': 1, 'releases': [data]})
            assert data['id'] == release['tag_name'] and data['version'] == release['tag_name'].removeprefix('poolai-').removeprefix('v')
            assert data['channel'] == ('preview' if release['prerelease'] else 'stable')
            data['published_at'] = release['published_at']
            if release.get('body', '').strip():
                data['notes'] = [release['body'].strip()]
            if data['id'] in previous:
                assert previous[data['id']]['artifacts'] == data['artifacts'], 'Published packages are immutable'
                imported.append(data)
                continue
            for file in data['artifacts']:
                if file.get('distribution') in ('app-store', 'testflight'):
                    continue
                cached = ASSETS / 'packages' / data['id'] / file['file_name']
                if current is None and cached.exists() and cached.stat().st_size == file['size'] and digest(cached) == file['sha256']:
                    continue
                asset = assets[file['file_name']]
                assert asset['size'] == file['size']
                if asset.get('digest'):
                    assert asset['digest'] == 'sha256:' + file['sha256']
                expected_url = 'https://github.com/' + REPOSITORY + '/releases/download/' + quote(data['id'], safe='') + '/' + quote(file['file_name'], safe='')
                assert asset['browser_download_url'] == expected_url
                target = downloads / data['id'] / file['file_name']
                target.parent.mkdir(parents=True, exist_ok=True)
                with urlopen(Request(expected_url, headers={'User-Agent': 'PoolAI-Website-Release-Sync/1'}), timeout=120) as response, target.open('wb') as output:
                    size = 0
                    while chunk := response.read(1024 * 1024):
                        size += len(chunk)
                        assert size <= file['size']
                        output.write(chunk)
                assert target.stat().st_size == file['size'] and digest(target) == file['sha256']
            imported.append(data)
        if current is not None:
            import tarfile
            previous.update({item['id']: item for item in imported})
            merged = {'schema_version': 1, 'releases': sorted(previous.values(), key=lambda x: x['published_at'], reverse=True)}
            if merged == current:
                print('CATALOG_UNCHANGED', len(previous))
                return
            catalog = downloads / 'releases/index.json'
            catalog.parent.mkdir(exist_ok=True)
            catalog.write_text(json.dumps(validate(merged), ensure_ascii=False, sort_keys=True, indent=2) + '\n', encoding='utf-8')
            with tarfile.open('delta.tar', 'x:') as archive:
                archive.add(catalog, arcname='releases/index.json')
                for path in sorted(downloads.glob('*/*')):
                    if path != catalog:
                        archive.add(path, arcname='downloads/' + path.relative_to(downloads).as_posix())
        elif imported:
            publish({'schema_version': 1, 'releases': imported}, downloads, ASSETS)
        else:
            print('RELEASE_SYNC=NO_NEW_PUBLISHED_RELEASES')


if __name__ == '__main__':
    synchronize()
