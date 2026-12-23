#!/usr/bin/env python3
"""Package the built MV3 extension, excluding tests, build tools and secrets."""
import hashlib
import json
from pathlib import Path
import zipfile

WALLET = Path(__file__).resolve().parents[1]
EXT = WALLET / 'chrome-ext'
DIST = WALLET / 'dist'
FILES = (
    'api.js', 'background.js', 'core.js', 'format.js', 'manifest.json', 'networks.js',
    'offscreen.html', 'offscreen.js', 'popup.css', 'popup.html', 'popup.js',
    'prover-worker.js', 'qr.js', 'send.js', 'ui.js', 'vault.js',
    'icons/icon16.png', 'icons/icon48.png', 'icons/icon128.png',
    'wasm/tensorcash_wallet_core.js', 'wasm/tensorcash_wallet_core_bg.wasm',
)
manifest = json.loads((EXT / 'manifest.json').read_bytes())
assert manifest['version'] == '0.2.1' and manifest['manifest_version'] == 3
assert (EXT / 'wasm/tensorcash_wallet_core_bg.wasm').read_bytes().startswith(b'\0asm')
DIST.mkdir(exist_ok=True)
stem = DIST / f"nulrix-wallet-chrome-v{manifest['version']}"
archive = stem.with_name(stem.name + '.zip')
temp = archive.with_suffix('.zip.part')
with zipfile.ZipFile(temp, 'w', zipfile.ZIP_DEFLATED, compresslevel=9) as z:
    for file in sorted(FILES):
        data = (EXT / file).read_bytes()
        entry = zipfile.ZipInfo(file)
        entry.create_system = 3
        entry.external_attr = 0o100644 << 16
        z.writestr(entry, data, compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)
    license_entry = zipfile.ZipInfo('LICENSE')
    license_entry.create_system = 3
    license_entry.external_attr = 0o100644 << 16
    z.writestr(license_entry, (WALLET / 'LICENSE').read_bytes(), compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)
with zipfile.ZipFile(temp) as z:
    assert z.testzip() is None
    assert sorted(z.namelist()) == sorted((*FILES, 'LICENSE'))
    for file in FILES:
        assert z.read(file) == (EXT / file).read_bytes()
temp.replace(archive)
digest = hashlib.sha256(archive.read_bytes()).hexdigest()
stem.with_name(stem.name + '.sha256').write_text(f'{digest}  {archive.name}\n')
print(f'{archive}: {archive.stat().st_size} bytes; SHA-256 {digest}')
