import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
from release import require, digest


def fetch(origin, path, file, partial=False):
    args = ['curl', '--silent','--show-error','--fail','--max-time','240','--retry','2',
            '--proto','=https','-o',str(file),'-w','%{http_code}']
    if origin:
        args += ['--resolve','poolai.online:443:47.103.120.1','--noproxy','poolai.online']
    if partial:
        args += ['--range','0-0']
    status = subprocess.check_output(args+['https://poolai.online'+path], text=True)
    require(status == ('206' if partial else '200'), 'wrong HTTP status '+status)


def verify(manifest, previous):
    target = json.loads(manifest.read_text(encoding='utf8'))
    with tempfile.TemporaryDirectory() as directory:
        file = Path(directory)/'response'
        for pin in (True, False):
            fetch(pin, '/releases/index.json',file)
            releases = json.loads(file.read_bytes())['releases']
            require(releases[0]['id']==target['id'] and releases[0]['artifacts']==target['artifacts'], 'catalog not current')
            require(previous in {r['id'] for r in releases} and releases[0]['notes'], 'history or notes missing')
            for item in target['artifacts']:
                fetch(pin,item['url'],file,True)
                require(file.stat().st_size==1,'range length')
                fetch(pin,item['url'],file)
                require(file.stat().st_size==item['size'] and digest(file)==item['sha256'], 'bad full download')
                print('origin' if pin else 'public', item['platform'], '206 SHA256 OK')


if __name__=='__main__':
    verify(Path(sys.argv[1]),sys.argv[2])
