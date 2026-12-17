import json
import re
import sys
import subprocess
from pathlib import Path
from release import SUFFIX, digest, require


def verify(folder, doc, revision, main, tagged):
    require(re.fullmatch('[0-9a-f]{40}', revision) and revision == main == tagged, 'main/tag/build mismatch')
    version = doc['version']
    tag = 'poolai-v' + version
    require(re.fullmatch(r'[0-9]+[.][0-9]+[.][0-9]+', version) and doc['id'] == tag and doc['channel'] == 'stable', 'release identity')
    require(doc['notes'] == Path(__file__).with_name('notes.txt').read_text(encoding='utf8').strip().splitlines(), 'notes mismatch')
    items = doc['artifacts']
    require(len(items) == 4 and {a['platform'] for a in items} == set(SUFFIX), 'need four platforms')
    for item in items:
        os_name = item['platform']
        arch, suffix = SUFFIX[os_name]
        name = f'PoolAIDesk-{version}-{suffix}'
        file = folder / name
        require(item['arch'] == arch and item['file_name'] == name and item['url'] == f'/downloads/{tag}/{name}', 'path or arch mismatch')
        require(item.get('distribution') == ('unsigned-ipa' if os_name == 'ios' else None), 'distribution mismatch')
        require(file.is_file() and not file.is_symlink() and file.stat().st_size == item['size'] > 0, 'missing or truncated file')
        require(digest(file) == item['sha256'], 'artifact digest mismatch')
    return tag


def remote_identity(version):
    require(re.fullmatch(r'[0-9]+[.][0-9]+[.][0-9]+', version), 'invalid version')
    main = 'refs/heads/main'
    tag = 'refs/tags/poolai-v' + version
    output = subprocess.check_output([
        'git', '-c', 'http.version=HTTP/1.1', 'ls-remote', '--refs',
        'https://github.com/WangSiangCun/rustdesk-custom.git', main, tag,
    ], text=True, timeout=30)
    refs = {ref: oid for oid, ref in (line.split() for line in output.splitlines())}
    require(main in refs and tag in refs, 'remote main or candidate tag missing')
    return refs[main], refs[tag]


def checked_release(folder):
    doc = json.loads((folder / 'poolai-release.json').read_text(encoding='utf8'))
    head = subprocess.check_output(['git', 'rev-parse', 'HEAD'], text=True).strip()
    for platform in SUFFIX:
        built = (folder / (platform + '.revision')).read_text(encoding='ascii').strip()
        require(built == head, platform + ' build revision mismatch')
    refs = remote_identity(doc['version'])
    verify(folder, doc, head, *refs)
    return head, doc


if __name__ == '__main__':
    revision, manifest = checked_release(Path(sys.argv[1]))
    print(manifest['id'], revision)
