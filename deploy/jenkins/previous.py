"""Choose the last deployed stable release, not an unpublished candidate tag."""
import json
from pathlib import Path
import re
import subprocess
import tempfile

from release import require
from verify_site import fetch


def select_previous(catalog, version, tags):
    require(catalog.get('schema_version') == 1, 'Unsupported deployed catalog')
    current = tuple(map(int, version.split('.')))
    candidates = []
    for item in catalog['releases']:
        if item.get('channel') != 'stable':
            continue
        previous = item.get('version', '')
        require(re.fullmatch(r'[0-9]+[.][0-9]+[.][0-9]+', previous), 'Invalid deployed stable version')
        tag = 'poolai-v' + previous
        require(item.get('id') == tag and tag in tags, 'Deployed release has no matching immutable tag')
        number = tuple(map(int, previous.split('.')))
        require(number <= current, 'Deployed release is newer than candidate')
        if number < current:
            candidates.append((number, tag))
    require(candidates, 'No previously deployed stable release')
    return max(candidates)[1]


def main():
    version = re.search(r'^version: ([0-9.]+)[+]',
                        Path('flutter/pubspec.yaml').read_text(encoding='utf8'), re.M).group(1)
    tags = subprocess.check_output(['git', 'tag', '--list', 'poolai-v*'], text=True).splitlines()
    with tempfile.TemporaryDirectory() as folder:
        target = Path(folder) / 'catalog.json'
        fetch(True, '/releases/index.json', target)
        previous = select_previous(json.loads(target.read_bytes()), version, tags)
    subprocess.run(['git', 'merge-base', '--is-ancestor', previous, 'HEAD'], check=True)
    print(previous)


if __name__ == '__main__':
    main()
