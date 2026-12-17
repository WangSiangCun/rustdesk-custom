import re
import subprocess
from pathlib import Path


current = 'poolai-v' + re.search(r'^version: ([0-9.]+)[+]', Path('flutter/pubspec.yaml').read_text(encoding='utf8'), re.M).group(1)
tags = subprocess.check_output(['git','tag','--list','poolai-v*'], text=True).splitlines()
versions = [t for t in tags if re.fullmatch(r'poolai-v[0-9]+[.][0-9]+[.][0-9]+',t) and t != current]
print(max(versions, key=lambda t: tuple(map(int, t[8:].split('.')))))
