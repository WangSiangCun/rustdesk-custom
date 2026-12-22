"""Adopt a reviewed receipt without starting any builds or publishing anything."""
import json
import os
from pathlib import Path
import sys

from hosted_build import github, ready, remote_identity, require, WORKFLOWS, PACKAGES


def adopt(source, receipt, version, revision):
    require(not receipt.exists(), 'Existing dispatch receipt')
    require(remote_identity(version) == (revision, revision), 'Tag or main changed')
    state = json.loads(source.read_bytes())
    require(ready(state, version, revision), 'Actions not finished')
    for workflow, rid in state['runs'].items():
        run = github(f'runs/{rid}')
        require(run['head_branch'] == state['tag'], f'Not dispatched on the release tag: {rid}')
        listing = github(f'runs/{rid}/artifacts?per_page=100')
        require(listing['total_count'] == len(listing['artifacts']), 'Incomplete artifact listing')
        for platform in WORKFLOWS[workflow]:
            name, _ = PACKAGES[platform]
            matches = [item for item in listing['artifacts'] if item['name'] == name]
            require(len(matches) == 1 and not matches[0]['expired'], 'Missing or duplicate: ' + name)
    with receipt.open('x', encoding='utf-8') as output:
        json.dump(state, output)
    print('Adopted validated release run IDs:', state['runs'], flush=True)


if __name__ == '__main__':
    adopt(Path(sys.argv[1]), Path('dispatch.json'), os.environ['DESK_VERSION'], os.environ['RELEASE_SHA'])
