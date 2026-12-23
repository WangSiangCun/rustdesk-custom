import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import zipfile

import hosted_build as h
import adopt_runs as recovery
from previous import select_previous


class PreviousReleaseTest(unittest.TestCase):
    def test_unpublished_candidate_is_not_previous_deployment(self):
        catalog = {'schema_version': 1, 'releases': [
            {'id': 'poolai-v1.5.9', 'version': '1.5.9', 'channel': 'stable'},
            {'id': 'poolai-v1.5.8', 'version': '1.5.8', 'channel': 'stable'}]}
        tags = ['poolai-v1.5.8', 'poolai-v1.5.9', 'poolai-v1.5.10', 'poolai-v1.5.11']
        self.assertEqual(select_previous(catalog, '1.5.11', tags), 'poolai-v1.5.9')
        for row, current, known in [
            ({'schema_version': 2, 'releases': []}, '1.5.11', tags),
            (catalog, '1.5.8', tags),
            (catalog, '1.5.11', ['poolai-v1.5.8']),
            ({'schema_version': 1, 'releases': []}, '1.5.11', tags),
        ]:
            with self.subTest(catalog=row, current=current, tags=known):
                with self.assertRaises(ValueError):
                    select_previous(row, current, known)


class RecoveryNotesTest(unittest.TestCase):
    def test_pinned_release_notes_and_manifest_agree(self):
        import plistlib
        import release as catalog
        import gate
        version, code = '1.5.17', '85'
        notes = Path(recovery.__file__).with_name('notes.txt').read_text(encoding='utf-8').strip().splitlines()
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            pe = bytearray(1024); pe[:2] = b'MZ'; pe[60:64] = (128).to_bytes(4, 'little'); pe[128:134] = b'PE\0\0\x64\x86'
            (folder / 'PoolAIDesk-1.5.17-windows-x86_64.exe').write_bytes(pe)
            (folder / 'PoolAIDesk-1.5.17-macos-aarch64.dmg').write_bytes(bytes(512) + b'koly' + bytes(508))
            (folder / 'PoolAIDesk-1.5.17-universal.apk').write_bytes(bytes(1024))
            with zipfile.ZipFile(folder / 'PoolAIDesk-1.5.17-ios-aarch64-unsigned.ipa', 'w') as archive:
                archive.writestr('Payload/PoolAIDesk.app/Info.plist', plistlib.dumps(dict(CFBundleIdentifier='online.poolai.desk', CFBundleVersion=code, CFBundleShortVersionString=version)))
                archive.writestr('Payload/PoolAIDesk.app/fixture', bytes(1024))
            # This fixture tests release metadata, not real package signatures.
            with patch.object(catalog, 'check_android'):
                doc = catalog.assemble(folder, version, code, notes)
            self.assertEqual(gate.verify(folder, doc, '7'*40, '7'*40, '7'*40), 'poolai-v1.5.17')
            stale = [notes[0].replace(version, '1.5.16'), *notes[1:]]
            with self.assertRaisesRegex(ValueError, '^release notes$'):
                catalog.assemble(folder, version, code, stale)
            with patch.dict(doc, notes=stale), self.assertRaisesRegex(ValueError, '^notes mismatch$'):
                gate.verify(folder, doc, '7'*40, '7'*40, '7'*40)


class HostedBuildTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)
        self.output = self.dir / 'dist'
        self.sha = '7' * 40
        self.version = '1.5.9'
        self.dispatches = []
        self.runs = {}
        self.listings = {}
        self.archives = {}
        for rid, (workflow, platforms) in enumerate(h.WORKFLOWS.items(), 100):
            repo = {'full_name': h.REPO}
            self.runs[rid] = dict(id=rid, path='.github/workflows/' + workflow, event='workflow_dispatch',
                                  head_sha=self.sha, repository=repo, head_repository=repo, run_attempt=1,
                                  status='completed', conclusion='success')
            items = []
            for platform in platforms:
                name, template = h.PACKAGES[platform]
                archive = self.dir / (platform + '.zip')
                with zipfile.ZipFile(archive, 'w') as z:
                    z.writestr(template.format(self.version), platform.encode())
                self.archives[name] = archive
                items.append(dict(id=len(self.archives), name=name, expired=False,
                                  workflow_run=dict(id=rid, head_sha=self.sha), digest='sha256:' + h.digest(archive)))
            self.listings[rid] = dict(total_count=len(items), artifacts=items)

    def api(self, path, payload=None):
        if payload is not None:
            self.assertEqual(payload, {'ref': 'poolai-v1.5.9'})
            self.dispatches.append(path)
            return dict(workflow_run_id=99 + len(self.dispatches))
        rid = int(path.split('/')[1])
        return self.listings[rid] if '/artifacts' in path else self.runs[rid]

    def build(self):
        self.dispatches.clear()
        def download(item, path):
            path.write_bytes(self.archives[item['name']].read_bytes())
        with patch.object(h, 'github', self.api), patch.object(h, 'download_artifact', download), \
                patch.object(h, 'remote_identity', return_value=(self.sha, self.sha)):
            receipt = h.dispatch(self.version, self.sha, self.output)
            h.collect_all(json.loads(json.dumps(receipt)), self.version, self.sha, self.output)

    def test_pending_does_not_redispatch(self):
        with patch.object(h, 'github', self.api), patch.object(h, 'remote_identity', return_value=(self.sha, self.sha)):
            receipt = h.dispatch(self.version, self.sha, self.output)
            with patch.dict(self.runs[100], status='queued', conclusion=None):
                self.assertFalse(h.ready(receipt, self.version, self.sha))
                with self.assertRaises(ValueError):
                    h.collect_all(receipt, self.version, self.sha, self.output)
                with patch.dict(self.runs[102], conclusion='failure'), self.assertRaises(ValueError):
                    h.ready(receipt, self.version, self.sha)
            self.assertTrue(h.ready(receipt, self.version, self.sha))
            self.assertEqual(len(self.dispatches), 3)
            self.assertFalse(self.output.exists())

    def test_recovery_reuses_only_completed_tag_runs(self):
        tag = 'poolai-v' + self.version
        source = self.dir / 'reviewed.json'
        receipt = self.dir / 'dispatch.json'
        state = dict(tag=tag, sha=self.sha, runs=dict(zip(h.WORKFLOWS, self.runs)))
        source.write_text(json.dumps(state))
        for run in self.runs.values():
            run['head_branch'] = tag
        with (
            patch.object(h, 'github', self.api),
            patch.object(recovery, 'github', self.api),
            patch.object(recovery, 'remote_identity', return_value=(self.sha, self.sha)),
        ):
            for patch_data, obj in [({'head_branch': 'main'}, self.runs[102]),
                                    ({'run_attempt': 2}, self.runs[102]),
                                    ({'status': 'queued'}, self.runs[102]),
                                    ({'expired': True}, self.listings[101]['artifacts'][0])]:
                with self.subTest(patch_data=patch_data), patch.dict(obj, patch_data):
                    with self.assertRaises(ValueError):
                        recovery.adopt(source, receipt, self.version, self.sha)
                    self.assertFalse(receipt.exists())
            recovery.adopt(source, receipt, self.version, self.sha)
        self.assertEqual(json.loads(receipt.read_text()), state)
        self.assertEqual(self.dispatches, [])

    def test_corrupt_dispatch_receipt(self):
        with patch.object(h, 'github', self.api), patch.object(h, 'remote_identity', return_value=(self.sha, self.sha)):
            receipt = h.dispatch(self.version, self.sha, self.output)
        with patch.object(h, 'github') as api:
            for key, value in [('sha', '0'*40), ('tag', 'old'), ('runs', {}), ('runs', dict.fromkeys(h.WORKFLOWS, 3))]:
                with patch.dict(receipt, {key: value}), self.assertRaises(ValueError):
                    h.ready(receipt, self.version, self.sha)
            api.assert_not_called()

    def test_three_runs_four_packages(self):
        self.build()
        self.assertEqual(len(set(self.dispatches)), 3)
        data = json.loads((self.output / 'provenance.json').read_bytes())
        self.assertEqual(set(data['artifacts']), {'windows', 'macos', 'ios', 'android'})
        for platform, receipt in data['artifacts'].items():
            self.assertEqual((self.output / receipt['file']).read_bytes(), platform.encode())
            self.assertEqual((self.output / (platform + '.revision')).read_text().strip(), self.sha)

    def test_invalid_run(self):
        for field, value in [('head_sha', '1' * 40), ('event', 'push'), ('conclusion', 'failure'),
                             ('run_attempt', 2), ('path', 'other.yml')]:
            with self.subTest(field=field), patch.dict(self.runs[100], {field: value}):
                with self.assertRaises(ValueError):
                    self.build()
                self.assertFalse(self.output.exists())

    def test_invalid_artifact(self):
        item = self.listings[102]['artifacts'][0]
        for field, value in [('digest', 'bad'), ('expired', True), ('workflow_run', {'id': 55}), ('name', 'stale')]:
            with self.subTest(field=field), patch.dict(item, {field: value}):
                with self.assertRaises(ValueError):
                    self.build()
                self.assertFalse(self.output.exists())

    def test_no_dispatch_on_moved_tag(self):
        with patch.object(h, 'remote_identity', return_value=(self.sha, '1' * 40)), \
                patch.object(h, 'github') as api, self.assertRaises(ValueError):
            receipt = h.dispatch(self.version, self.sha, self.output)
            h.collect_all(json.loads(json.dumps(receipt)), self.version, self.sha, self.output)
        api.assert_not_called()


if __name__ == '__main__':
    unittest.main()
