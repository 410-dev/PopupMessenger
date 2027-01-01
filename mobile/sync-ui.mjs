// Copies the page parts shared with the desktop app (../ui) into this app's page.
// Runs before every build (tauri.conf.json).
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const to = path.join(here, 'ui/shared');
fs.mkdirSync(to, { recursive: true });
for (const f of ['theme.js', 'base.css', 'core.js', 'chat.js', 'chat-look.js']) fs.copyFileSync(path.join(here, '../ui', f), path.join(to, f));
