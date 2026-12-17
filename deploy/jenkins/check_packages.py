from pathlib import Path
import copy
import json
import sys
import unittest
from unittest.mock import patch
import gate


class ReleaseTest(unittest.TestCase):
    def test_packages(self):
        self.assertEqual(gate.verify(folder, doc, rev, rev, rev), doc['id'])
        for field, value in [('file_name', '../outside.exe'), ('sha256', '0' * 64), ('platform', 'android')]:
            changed = copy.deepcopy(doc)
            changed['artifacts'][0][field] = value
            with self.subTest(field=field), self.assertRaises(ValueError):
                gate.verify(folder, changed, rev, rev, rev)
        for main, tag in [(rev, ''), ('f'*40, rev), (rev, 'f'*40)]:
            with self.assertRaisesRegex(ValueError, 'mismatch'):
                gate.verify(folder, doc, rev, main, tag)

    def test_missing_and_unsigned(self):
        changed = copy.deepcopy(doc)
        next(a for a in changed['artifacts'] if a['platform']=='ios').pop('distribution')
        with self.assertRaisesRegex(ValueError, 'distribution'):
            gate.verify(folder, changed, rev, rev, rev)
        changed['artifacts'].pop()
        with self.assertRaisesRegex(ValueError, 'four platforms'):
            gate.verify(folder, changed, rev, rev, rev)

    def test_no_remote_tag(self):
        with patch('gate.subprocess.check_output', return_value=rev+' refs/heads/main'), self.assertRaisesRegex(ValueError, 'missing'):
            gate.remote_identity(doc['version'])


if __name__ == '__main__':
    folder = Path(sys.argv.pop(1))
    doc = json.loads((folder / 'poolai-release.json').read_text(encoding='utf8'))
    rev = 'a'*40
    unittest.main()
