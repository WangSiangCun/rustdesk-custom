"""Read-only Jenkins inventory check. No secrets or build requests.

Supply a JSON file with agents (computer/api/json including assignedLabels,
numExecutors and offline) and creds (credential IDs and typeName only).
Exit 2 if requirements are missing. This cannot certify working toolchains.
"""
import json
from pathlib import Path
import re
import sys


def check(pipeline, inventory):
    labels = set(re.findall(r"agent\s*\{\s*label\s+'([^']+)'", pipeline))
    bindings = re.findall(r"(\w+)\(credentialsId:\s*'([^']+)'", pipeline)
    if not labels or not bindings:
        raise ValueError('No explicit labels or bindings: inspect the pipeline syntax')
    online = set()
    for node in inventory['agents']['computer']:
        if node['offline'] or node.get('temporarilyOffline') or node['numExecutors'] < 1:
            continue
        online.update(label['name'] for label in node['assignedLabels'])
    types = {'file': 'Secret file', 'string': 'Secret text',
             'sshUserPrivateKey': 'SSH Username with private key'}
    found = {c['id']: c['typeName'] for c in inventory['creds']['credentials']}
    needed = {cid: types[binding] for binding, cid in bindings}
    return {'missing_labels': sorted(labels - online),
            'missing_credentials': sorted(needed.keys() - found.keys()),
            'wrong_type_or_locale': sorted(cid for cid in needed.keys() & found.keys()
                                           if needed[cid] != found[cid])}


if __name__ == '__main__':
    pipeline = Path(__file__).with_name('Jenkinsfile').read_text(encoding='utf8')
    result = check(pipeline, json.loads(Path(sys.argv[1]).read_bytes()))
    print(json.dumps(result, sort_keys=True))
    sys.exit(2 if any(result.values()) else 0)
