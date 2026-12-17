"""Publish only the pinned build. Reuse a matching draft; never overwrite assets."""
import json
import os
from pathlib import Path
import sys
from urllib.parse import quote
from urllib.request import Request, HTTPRedirectHandler, build_opener
from gate import checked_release, remote_identity, require, digest

REPO = 'WangSiangCun/rustdesk-custom'
API = 'https://api.github.com/repos/' + REPO


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args):
        raise ValueError('Unexpected GitHub API redirect')


def api(path, method='GET', data=None, file=None):
    headers = {'Authorization': 'Bearer ' + os.environ['DESK_RELEASE_TOKEN'],
               'User-Agent': 'PoolAIDesk-Jenkins', 'Accept': 'application/vnd.github+json'}
    base = API
    if file:
        base = 'https://uploads.github.com/repos/' + REPO
        headers['Content-Type'] = 'application/octet-stream'
        body = file.read_bytes()
    else:
        headers['Content-Type'] = 'application/json'
        body = None if data is None else json.dumps(data).encode()
    req = Request(base + path, data=body, headers=headers, method=method)
    with build_opener(NoRedirect).open(req, timeout=240) as res:
        return json.load(res)


def assets(release, expected):
    found = set()
    for item in release['assets']:
        n = item['name']
        require(n in expected and n not in found and item['state']=='uploaded', 'unexpected or incomplete asset')
        require((item['size'],item['digest']) == expected[n], 'published asset mismatch: ' + n)
        found.add(n)
    return found


def publish(folder):
    head, doc = checked_release(folder)
    tag = doc['id']
    notes = '\n'.join(doc['notes'])
    meta = folder / 'poolai-release.json'
    expected = {a['file_name']: (a['size'], 'sha256:'+a['sha256']) for a in doc['artifacts']}
    expected[meta.name] = (meta.stat().st_size, 'sha256:'+digest(meta))
    current = api('/releases/latest')
    matches = [r for r in api('/releases?per_page=100') if r['tag_name']==tag]
    require(len(matches)<=1, 'duplicate releases')
    require(len(expected)==5, 'five assets required')
    if current['tag_name'] != tag:
        previous = tuple(map(int,current['tag_name'].removeprefix('poolai-v').split('.')))
        require(tuple(map(int,doc['version'].split('.'))) > previous, 'version regression')
    else:
        require(matches and matches[0]['id']==current['id'], 'latest release mismatch')
    release = matches[0] if matches else api('/releases','POST',dict(tag_name=tag,target_commitish=head,
        name=doc['title'],body=notes,draft=True,prerelease=False))
    require(release['target_commitish']==head and release['tag_name']==tag and not release['prerelease']
            and release['body'].replace('\r\n','\n')==notes, 'wrong release identity')
    path = '/releases/' + str(release['id'])
    present = assets(release,expected)
    if release['draft']:
        for name in expected:
            if name not in present:
                item = api(path+'/assets?name='+quote(name,safe=''), 'POST', file=folder/name)
                require(assets({'assets':[item]},expected)=={name}, 'upload validation failed')
        draft = api(path)
        require(draft['draft'] and draft['tag_name']==tag and draft['target_commitish']==head and
                assets(draft,expected)==set(expected), 'draft incomplete')
        require(remote_identity(doc['version'])==(head,head), 'source changed during upload')
        require(api('/releases/latest')['id']==current['id'], 'concurrent release')
        api(path,'PATCH',dict(draft=False,make_latest='true'))
    latest = api('/releases/latest')
    require(latest['id']==release['id'] and not latest['draft'] and latest['tag_name']==tag
            and assets(latest,expected)==set(expected), 'latest mismatch')
    print('GITHUB_LATEST_VERIFIED',tag,head)


if __name__ == '__main__':
    publish(Path(sys.argv[1]))
