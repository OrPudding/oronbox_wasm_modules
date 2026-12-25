#!/usr/bin/env python3
"""Fetch the unmodified upstream WASI command artifact pinned by sources.json."""
import hashlib
import json
import os
from pathlib import Path
import urllib.request
root = Path(__file__).resolve().parents[1]
spec = json.loads((root / 'tool/sources.json').read_text())['quickjs']
output = Path(os.environ.get('OUTPUT_DIR', root / 'dist')) / 'quickjs.wasm'
output.parent.mkdir(parents=True, exist_ok=True)
with urllib.request.urlopen(spec['url']) as response:
    data = response.read()
if hashlib.sha256(data).hexdigest() != spec['sha256']:
    raise ValueError('QuickJS artifact checksum mismatch')
output.write_bytes(data)
