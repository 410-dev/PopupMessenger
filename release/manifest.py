#!/usr/bin/env python3
"""Makes the signed list of a release (docs/relay-protocol.md 14) next to its files.

  manifest.py <folder> <version> <notes file or -> <kind>=<file name> ...

The key: $UPDATE_KEY (a file made with `npx tauri signer generate`), by default
~/.config/popupmessenger/update.key. It is checked against relay/updates.pub, which the
apps have built in ($UPDATE_PUB for tests)."""
import base64, hashlib, json, os, pathlib, subprocess, sys

root = pathlib.Path(__file__).resolve().parents[1]
folder, version, notes, *files = sys.argv[1:]
folder = pathlib.Path(folder).resolve()
key = os.environ.get('UPDATE_KEY') or str(pathlib.Path.home() / '.config/popupmessenger/update.key')
pub = pathlib.Path(os.environ.get('UPDATE_PUB') or root / 'relay/updates.pub').read_text().splitlines()[1]
m = {'version': version, 'notes': '' if notes == '-' else pathlib.Path(notes).read_text(encoding='utf-8').strip(),
     # Relay protocols this version speaks. Take one out only when no server needs it any more.
     'protocols': [1], 'files': {}}
for f in files:
    kind, name = f.split('=', 1)
    b = (folder / name).read_bytes()
    m['files'][kind] = {'name': name, 'size': len(b), 'sha256': hashlib.sha256(b).hexdigest()}
out = folder / 'updates.json'
out.write_bytes(json.dumps(m, ensure_ascii=False, indent=1).encode())
npx = 'npx.cmd' if os.name == 'nt' else 'npx'
r = subprocess.run([npx, 'tauri', 'signer', 'sign', '-f', key, '-p', '', str(out)], cwd=root, capture_output=True, text=True)
sig = folder / 'updates.json.sig'
if r.returncode or not sig.exists():
    sys.exit(r.stderr or r.stdout)
text = base64.b64decode(sig.read_text())
sig.unlink()
(folder / 'updates.json.minisig').write_bytes(text)
# Signed with the key the apps know? The id is in both.
if base64.b64decode(text.decode().splitlines()[1])[2:10] != base64.b64decode(pub)[2:10]:
    sys.exit('this is not the key of updates.pub: no app would accept the release')
print(f'{version}: {", ".join(m["files"])}')
