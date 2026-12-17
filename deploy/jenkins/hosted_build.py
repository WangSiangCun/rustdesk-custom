"""Dispatch by immutable release tag. Never guess the latest run or reuse a branch artifact."""
import json
import os
from pathlib import Path
import re
import shutil
import stat
import tempfile
import sys
from urllib.error import HTTPError
from urllib.parse import urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener
import zipfile

from gate import remote_identity
from release import require, digest

REPO = 'WangSiangCun/rustdesk-custom'
API = 'https://api.github.com/repos/' + REPO + '/actions/'
WORKFLOWS = {
    'poolai-customer.yml': ('windows', 'macos'),
    'poolai-mobile.yml': ('android',),
    'poolai-ios.yml': ('ios',),
}
PACKAGES = {
    'windows': ('PoolAIDesk-windows-x86_64-candidate', 'PoolAIDesk-{}-windows-x86_64.exe'),
    'macos': ('PoolAIDesk-macos-aarch64-candidate', 'PoolAIDesk-{}-macos-aarch64.dmg'),
    'android': ('PoolAIDesk-android-unsigned', 'PoolAIDesk-{}-universal-unsigned.apk'),
    'ios': ('PoolAIDesk-ios-unsigned-candidate', 'PoolAIDesk-ios-unsigned.xcarchive.zip'),
}


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def github(path, payload=None, download=False):
    headers = {'Authorization': 'Bearer ' + os.environ['DESK_RELEASE_TOKEN'],
               'Accept': 'application/vnd.github+json', 'X-GitHub-Api-Version': '2026-03-10',
               'Content-Type': 'application/json', 'User-Agent': 'PoolAIDesk-Jenkins'}
    req = Request(API + path, headers=headers,
                  data=json.dumps(payload).encode() if payload is not None else None)
    try:
        with build_opener(NoRedirect).open(req, timeout=45) as response:
            require(response.status == 200 and not download, 'Unexpected Actions response')
            return json.load(response)
    except HTTPError as error:
        if download and error.code == 302:
            return error.headers['Location']
        raise RuntimeError(f'Actions {path}: HTTP {error.code}') from None


def download_artifact(artifact, target):
    aid = artifact['id']
    require(type(aid) is int and aid > 0, 'Invalid artifact ID')
    url = github(f'artifacts/{aid}/zip', download=True)
    parsed = urlsplit(url)
    require(parsed.scheme == 'https' and parsed.port in (None, 443) and parsed.username is None and parsed.password is None
            and parsed.hostname and parsed.hostname.endswith(('.blob.core.windows.net',
            '.actions.githubusercontent.com', '.githubusercontent.com')), 'Unknown artifact host')
    # A new request is essential: the API Authorization header must not follow the redirect.
    try:
        with build_opener(NoRedirect).open(url, timeout=180) as response, target.open('xb') as dest:
            require(response.status == 200, 'Artifact download status')
            while block := response.read(1024 * 1024):
                dest.write(block)
                require(dest.tell() <= 512 * 1024 * 1024, 'Archive too large')
    except OSError:
        raise RuntimeError(f'Artifact {aid} download failed') from None


def unpack(archive, artifact, output):
    require('sha256:' + digest(archive) == artifact['digest'], 'Archive digest mismatch')
    with zipfile.ZipFile(archive) as z:
        require(z.namelist() == [output.name], 'Unexpected archive contents')
        item = z.infolist()[0]
        require(0 < item.file_size <= 512 * 1024 * 1024 and not stat.S_ISLNK(item.external_attr >> 16),
                'Invalid package entry')
        with z.open(item) as reader, output.open('xb') as dest:
            shutil.copyfileobj(reader, dest)
        require(output.stat().st_size == item.file_size, 'Truncated package')


def validate_run(run, workflow, run_id, revision):
    require(run['id'] == run_id and run['event'] == 'workflow_dispatch'
            and run['path'].split('@')[0] == '.github/workflows/' + workflow
            and run['head_sha'] == revision and run['repository']['full_name'] == REPO
            and run['head_repository']['full_name'] == REPO and run['run_attempt'] == 1,
            f'Workflow identity mismatch: {run_id}')
    if run['status'] != 'completed':
        return False
    require(run['conclusion'] == 'success', f'Workflow {run_id}: {run["conclusion"]}')
    return True


def collect(workflow, run_id, revision, version, dest):
    listing = github(f'runs/{run_id}/artifacts?per_page=100')
    require(listing['total_count'] == len(listing['artifacts']), 'Incomplete artifact listing')
    receipts = {}
    for platform in WORKFLOWS[workflow]:
        name, filename = PACKAGES[platform]
        matches = [a for a in listing['artifacts'] if a['name'] == name]
        require(len(matches) == 1 and not matches[0]['expired'], 'Missing or duplicate: ' + name)
        item = matches[0]
        require(item['workflow_run']['id'] == run_id and item['workflow_run']['head_sha'] == revision,
                'Artifact origin mismatch')
        archive = dest / (name + '.zip')
        output = dest / filename.format(version)
        download_artifact(item, archive)
        unpack(archive, item, output)
        archive.unlink()
        (dest / (platform + '.revision')).write_text(item['workflow_run']['head_sha'] + '\n', encoding='ascii')
        receipts[platform] = dict(workflow=workflow, run=run_id, artifact=item['id'],
                                  archive=item['digest'], file=output.name, sha256=digest(output))
    return receipts


def dispatch(version, revision, target):
    require(re.fullmatch(r'\d+\.\d+\.\d+', version) and re.fullmatch('[a-f0-9]{40}', revision), 'Bad release ID')
    require(not target.exists(), 'Dirty output directory')
    require(remote_identity(version) == (revision, revision), 'Tag or main changed')
    tag = 'poolai-v' + version
    runs = {}
    for workflow in WORKFLOWS:
        # Never retry a dispatch automatically: a dropped response can hide an accepted POST.
        result = github(f'workflows/{workflow}/dispatches', {'ref': tag})
        rid = result['workflow_run_id']
        require(type(rid) is int and rid > 0 and rid not in runs, 'Missing or duplicate run ID')
        runs[rid] = workflow
        print('DISPATCH', workflow, tag, rid, flush=True)
    return {'tag': tag, 'sha': revision, 'runs': {workflow: rid for rid, workflow in runs.items()}}


def ready(state, version, revision):
    require(state['tag'] == 'poolai-v' + version and state['sha'] == revision, 'Wrong dispatch receipt')
    runs = state['runs']
    require(set(runs) == set(WORKFLOWS) and all(type(n) is int and n > 0 for n in runs.values())
            and len(set(runs.values())) == len(WORKFLOWS), 'Invalid workflow IDs')
    # Check every run, including failures on a different platform while one is queued.
    results = [validate_run(github(f'runs/{rid}'), wf, rid, revision) for wf, rid in runs.items()]
    return all(results)


def collect_all(state, version, revision, target):
    require(not target.exists(), 'Dirty output directory')
    require(ready(state, version, revision), 'Actions not finished')
    tag = state['tag']
    runs = {rid: wf for wf, rid in state['runs'].items()}
    with tempfile.TemporaryDirectory(dir=target.parent) as tmp:
        staging = Path(tmp) / 'packages'
        staging.mkdir()
        receipts = {}
        for rid, workflow in runs.items():
            receipts.update(collect(workflow, rid, revision, version, staging))
        require(set(receipts) == set(PACKAGES), 'Incomplete build')
        require(remote_identity(version) == (revision, revision), 'Source changed during compilation')
        (staging / 'provenance.json').write_text(json.dumps(dict(tag=tag, sha=revision, artifacts=receipts),
                                                           indent=2), encoding='utf8')
        staging.rename(target)


if __name__ == '__main__':
    version, revision = os.environ['DESK_VERSION'], os.environ['RELEASE_SHA']
    receipt = Path('dispatch.json')
    mode = sys.argv[1]
    if mode == 'dispatch':
        require(not receipt.exists(), 'Existing dispatch receipt')
        state = dispatch(version, revision, Path('dist'))
        with receipt.open('x', encoding='utf8') as out:
            json.dump(state, out)
    elif mode == 'poll':
        sys.exit(0 if ready(json.loads(receipt.read_bytes()), version, revision) else 3)
    elif mode == 'collect':
        collect_all(json.loads(receipt.read_bytes()), version, revision, Path('dist'))
    else:
        raise ValueError('Expected dispatch, poll or collect')
