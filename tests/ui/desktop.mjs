// Draws every desktop window against a made-up backend, in light and dark and at several
// sizes; saves screenshots and fails on layout problems.
//   node tests/ui/desktop.mjs [output folder]
import fs from 'node:fs';
import path from 'node:path';
import { audit, launch, root } from './lib.mjs';

const out = path.resolve(process.argv[2] || 'ui-shots');
fs.mkdirSync(out, { recursive: true });
// As it opens the first time, wide, and as small as it gets.
const MAIN = [[440, 780], [940, 660], [360, 420]];
const tab = (t) => ({ v: 'main', tab: t });
const click = (sel) => (p) => p.click(sel);
const room = async (p) => { await p.click('.roomrow'); await p.waitForSelector('.line'); await p.waitForTimeout(150); };
const step = async (p, n) => {
  await p.fill('input >> nth=0', 'https://relay.example.com'); await p.fill('input >> nth=1', 'ssk'); await p.click('.primary');
  if (n > 1) await p.click('.bar .primary');
  if (n > 2) await p.click('text=SSO로 로그인');
  await p.waitForTimeout(100);
};
const CASES = [
  ['people', tab('people'), MAIN, async (p) => { await p.click('.fold >> nth=0'); await p.hover('text=이영희 >> nth=-1'); }],
  ['people-search', tab('people'), [[700, 520]], async (p) => { await p.fill('.find input', '김'); }],
  ['people-address', tab('people'), [[360, 420]], async (p) => { await p.fill('.find input', 'kim@example:relay.example.com'); }],
  ['people-menu', tab('people'), [[700, 520]], async (p) => { await p.click('text=김철수 >> nth=-1', { button: 'right' }); }],
  ['people-empty', tab('people'), [[940, 660], [360, 420]], null, { empty: true }],
  ['chat-list', tab('chat'), MAIN],
  ['chat-room', tab('chat'), MAIN, room],
  ['chat-room-e2ee', tab('chat'), [[940, 660]], async (p) => { await room(p); await p.hover('.line.me >> nth=0'); }, { e2ee: true }],
  ['chat-write', tab('chat'), [[700, 520]], async (p) => { await room(p); await p.click('.write .round >> nth=0'); await p.fill('.write textarea', '여러 줄\n입력\n확인'); await p.hover('.line.first:not(.me) >> nth=-1'); await p.click('.line:hover .acts button >> nth=0'); }],
  ['chat-failed', tab('chat'), [[700, 520]], async (p) => { await room(p); await p.fill('.write textarea', '안 가는 메시지'); await p.keyboard.press('Enter'); await p.waitForSelector('.retry'); }, { sendfail: true }],
  ['chat-typing', tab('chat'), [[700, 520]], async (p) => { await room(p); await p.evaluate(() => window.__emit('chat-typing', { conn: 'c1', room: 'team', account: 'kim' })); await p.waitForSelector('.dots'); }],
  ['chat-reply', tab('chat'), [[700, 520]], async (p) => { await room(p); await p.hover('.line.first:not(.me) >> nth=-1'); await p.click('.line:hover .acts button >> nth=0'); await p.click('[aria-label="파일 첨부"]'); await p.waitForSelector('.fchip img'); }],
  ['chat-nopicture', tab('chat'), [[700, 520]], room, { nopic: true }],
  ['oled-chat', tab('chat'), [[940, 660]], room, { theme: 'oled' }],
  ['dark-chat', tab('chat'), [[940, 660]], room, { theme: 'dark' }],
  ['dark-settings', { v: 'settings' }, [[720, 600]], click('[title="모양"]'), { theme: 'dark' }],
  ['dark-notes', tab('notes'), MAIN, click('.list .row >> nth=1'), { theme: 'dark' }],
  ['chat-menu', tab('chat'), [[440, 780], [360, 420]], async (p) => { await p.click('.roomrow >> nth=0', { button: 'right' }); await p.waitForSelector('.float'); }],
  ['chat-delete', tab('chat'), [[440, 780]], async (p) => { await p.click('.roomrow >> nth=0', { button: 'right' }); await p.click('text=채팅방 삭제하기'); }],
  ['chat-rename', tab('chat'), [[440, 780]], async (p) => { await p.click('text=최수진', { button: 'right' }); await p.click('text=채팅방 이름 설정'); }],
  ['chat-lan', tab('chat'), MAIN, async (p) => { await p.click('.roomrow:has(.tag.lan)'); await p.waitForSelector('.line'); }],
  ['people-crowd', tab('people'), [[440, 780]], async (p) => { const n = await p.locator('.list .row').count(); if (n > 140) throw new Error(`${n} rows drawn`); }, { crowd: 1500 }],
  ['people-plain', tab('people'), [[440, 780]], null, { settings: { show_mine: false, show_recent: false, people_order: 'hide_lan', people_max: 10 }, crowd: 30 }],
  ['chat-new', tab('chat'), MAIN, async (p) => { await p.click('[aria-label="새 채팅"]'); await p.click('.picklist .row >> nth=0'); await p.click('.picklist .row >> nth=1'); }],
  ['chat-info', tab('chat'), [[700, 520]], async (p) => { await room(p); await p.click('[aria-label="채팅방 정보"]'); }],
  ['chat-norelay', tab('chat'), [[940, 660], [360, 420]], null, { norelay: true }],
  ['notes', tab('notes'), MAIN],
  ['notes-open', tab('notes'), MAIN, click('.list .row >> nth=1')],
  ['notes-sent', tab('notes'), [[700, 520]], async (p) => { await p.click('text=보낸 함'); await p.click('.list .row >> nth=0'); }],
  ['groups', tab('groups'), MAIN],
  ['groups-edit', tab('groups'), [[940, 660], [360, 420]], click('text=새 그룹')],
  ['groups-empty', tab('groups'), [[700, 520]], null, { empty: true }],
  ['room-window', { v: 'room', conn: 'c1', room: 'team' }, [[460, 620]]],
  ['popup', { v: 'popup', id: 'n2' }, [[420, 320]]],
  ['popup-stranger', { v: 'popup', id: 'n3' }, [[300, 180]]],
  ['sent', { v: 'sent', id: 's1' }, [[420, 320]]],
  ['compose', { v: 'compose', to: ['k1', 'k2', 'p1', 'l1'], files: ['/tmp/a.txt', '/tmp/folder/'], reply: null }, [[480, 480], [360, 380]]],
  ['compose-new', { v: 'compose', to: [], files: [], reply: null }, [[480, 480]]],
  ['compose-group', { v: 'compose', to: [], files: [], group: 'g1' }, [[480, 500]]],
  ['compose-failed', { v: 'compose', to: ['k1'], files: [], reply: 'n2' }, [[480, 480]], async (p) => { await p.keyboard.type('답장입니다'); await p.click('.bar .primary'); }],
  ['pick', { v: 'pick', files: ['/tmp/a.txt', '/tmp/b.txt'] }, [[400, 560]], click('.row >> nth=3')],
  ['recv', { v: 'recv', id: 'x', from: '김철수', count: 4, total: 9e7 }, [[360, 180]]],
  ['start-tab', { v: 'main', tab: '' }, [[440, 780]], async (p) => { if (!(await p.textContent('.tabs .on')).startsWith('쪽지')) throw new Error('opens on another tab'); }, { settings: { start_tab: 'notes' } }],
  // Following the system: dark is OLED black.
  ['system-theme', tab('people'), [[440, 780]], async (p) => {
    const got = await p.evaluate(() => [matchMedia('(prefers-color-scheme: dark)').matches, document.documentElement.hasAttribute('data-oled'), document.documentElement.hasAttribute('data-next')]);
    if (got[0] !== got[1] || !got[2]) throw new Error(`${got}`);
    await p.emulateMedia({ colorScheme: got[0] ? 'light' : 'dark' });
    await p.waitForTimeout(800);
    if (await p.evaluate(() => document.documentElement.hasAttribute('data-oled')) === got[0]) throw new Error('does not follow');
  }],
  ['settings', { v: 'settings' }, [[720, 600], [420, 420]]],
  ['settings-apply', { v: 'settings' }, [[720, 600]], async (p) => {
    const saved = () => p.evaluate(() => window.__calls.filter((c) => c[0] === 'save_settings').map((c) => c[1].s).pop());
    await p.fill('.settings .f input', '송호연'); await p.keyboard.press('Enter'); await p.waitForTimeout(60);
    if ((await saved())?.name !== '송호연' || await p.textContent('.face b') !== '송호연') throw new Error('name');
    await p.click('[title="모양"]'); await p.click('[aria-label="첫 화면"] >> text=채팅'); await p.waitForTimeout(60);
    if ((await saved()).start_tab !== 'chat') throw new Error('first screen');
    await p.click('text=내 기기 보이기'); await p.waitForTimeout(60);
    const s = await saved();
    if (s.show_mine !== false || s.name !== '송호연') throw new Error('switch');
    await p.click('text=OLED 블랙');
    if (await p.evaluate(() => localStorage.getItem('pm.theme')) !== 'oled') throw new Error('theme');
    await p.waitForTimeout(300);
  }],
  ...['모양', '알림과 실행', '파일', '네트워크', '릴레이 서버'].map((t, i) => [`settings-${i + 1}`, { v: 'settings' }, [[720, 600]], click(`[title="${t}"]`), { keys: true }]),
  ['settings-gpu', { v: 'settings' }, [[720, 600], [420, 420]], async (p) => {
    await p.click('[title="알림과 실행"]'); await p.click('text=GPU 직접 표시'); await p.click('.dialog .primary'); await p.waitForTimeout(250);
    const calls = await p.evaluate(() => window.__calls);
    if (!calls.some((c) => c[0] === 'save_settings' && c[1].s.gpu_direct) || !calls.some((c) => c[0] === 'restart')) throw new Error('not saved or not restarted');
    await p.locator('.warn >> visible=true').last().scrollIntoViewIfNeeded();
  }, { os: 'linux', gpu: true, settings: { gpu_direct: false } }],
  ['setup-1', { v: 'relaysetup' }, [[480, 600]]],
  ['setup-2', { v: 'relaysetup' }, [[480, 600]], (p) => step(p, 1), { selfsigned: true }],
  ['setup-3', { v: 'relaysetup' }, [[480, 600]], (p) => step(p, 2)],
  ['setup-sso', { v: 'relaysetup' }, [[480, 600]], (p) => step(p, 3)],
  ['toast', { v: 'toast', conn: 'c1', room: 'team', title: '배포 준비', from: '김철수', text: '네, 준비됐습니다. 그런데 한 가지만 더 확인하고 싶은 것이 있는데 잠깐 통화 가능하실까요? 급한 건 아닙니다.' }, [[340, 92]]],
];

const only = process.env.ONLY;
const b = await launch();
let bad = 0;
let n = 0;
for (const [name, view, sizes, act, mock] of CASES) {
  if (only && !new RegExp(`^${only}`).test(name)) continue;
  for (const [width, height] of sizes) {
    for (const scheme of ['light', 'dark']) {
      const page = await b.newPage({ viewport: { width, height }, colorScheme: scheme, reducedMotion: 'reduce', locale: 'ko-KR' });
      const errors = [];
      page.on('pageerror', (e) => errors.push(`script error: ${e.message}`));
      page.on('console', (m) => { if (m.type() === 'error') errors.push(`console: ${m.text()}`); });
      page.setDefaultTimeout(4000);
      await page.addInitScript(`window.__MOCK=${JSON.stringify(mock || {})};window.__VIEW=${JSON.stringify(view)};`);
      await page.addInitScript({ path: path.join(root, 'tests/ui/mock.js') });
      await page.goto(`file://${root}/ui/index.html`);
      await page.waitForTimeout(150);
      try { await act?.(page); } catch (e) { errors.push(`steps: ${e.message.split('\n')[0]}`); }
      await page.waitForTimeout(80);
      errors.push(...(await page.evaluate(audit, { touch: false })));
      await page.screenshot({ path: path.join(out, `${name}-${width}-${scheme}.png`) });
      n++;
      if (errors.length) { bad++; console.log(`✗ ${name} ${width}x${height} ${scheme}\n   ${[...new Set(errors)].slice(0, 12).join('\n   ')}`); }
      await page.close();
    }
  }
}
await b.close();
console.log(`${n} screens, ${bad} with problems`);
process.exit(bad ? 1 : 0);
