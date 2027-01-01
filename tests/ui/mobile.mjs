// Draws the phone page against a made-up backend, in light and dark, on a small, a usual
// and a wide screen; saves screenshots and fails on layout problems.
//   node tests/ui/mobile.mjs [output folder]
import fs from 'node:fs';
import path from 'node:path';
import '../../mobile/sync-ui.mjs';
import { audit, launch, root } from './lib.mjs';

const out = path.resolve(process.argv[2] || 'ui-shots');
fs.mkdirSync(out, { recursive: true });
const ALL = [[320, 568], [412, 915], [915, 412]];
const USUAL = [[412, 915]];
const tab = (n) => (p) => p.click(`nav.tabs button >> nth=${n}`);
const then = (...fs) => async (p) => { for (const f of fs) { await f(p); await p.waitForTimeout(60); } };
const click = (sel) => (p) => p.click(sel);
const room = then(tab(1), click('.roomrow >> nth=0'), (p) => p.waitForSelector('.line'));
const album = then(tab(1), click('.roomrow:has-text("최수진") >> nth=0'), (p) => p.waitForSelector('.line'), (p) => p.waitForTimeout(200));
// The last message of someone else, pulled sideways.
const swipe = async (p, by) => {
  const b = await p.locator('.line.first:not(.me) .bubble').last().boundingBox();
  const x = Math.min(b.x + 60, 300), y = b.y + b.height / 2;
  await p.mouse.move(x, y);
  await p.mouse.down();
  for (let i = 1; i <= 6; i++) await p.mouse.move(x + (by * i) / 6, y);
  await p.mouse.up();
  await p.waitForTimeout(80);
};
const settings = click('[aria-label="설정"]');
const setup = (n) => async (p) => {
  await p.fill('input >> nth=0', 'https://relay.example.com'); await p.fill('input >> nth=1', 'ssk'); await p.click('.btn.primary'); await p.waitForTimeout(60);
  if (n > 1) await p.click('text=계속 >> nth=-1');
  if (n > 2) await p.click('text=SSO로 로그인');
};
const CASES = [
  ['people', null, ALL],
  ['people-open', then(click('.fold >> nth=0')), USUAL],
  ['people-search', (p) => p.fill('#search', '개발'), ALL],
  ['people-empty', null, USUAL, { empty: true }],
  ['chat', tab(1), ALL],
  ['chat-room', room, ALL],
  ['chat-room-keyboard', then(room, (p) => p.evaluate(() => window.__pmInsets(24, 0, 0, 0, 300)), (p) => p.fill('.write textarea', '두 줄로\n쓰는 중')), [[412, 915], [320, 568]]],
  ['chat-files', then(room, async (p) => { const c = p.waitForEvent('filechooser'); await p.click('[aria-label="파일 첨부"]'); await (await c).setFiles([{ name: '아주-긴-이름의-파일-하나-둘-셋-넷-다섯.pdf', mimeType: 'application/pdf', buffer: Buffer.from('x') }]); }), [[320, 568]]],
  ['chat-swipe', then(room, (p) => swipe(p, 90), async (p) => { if (!(await p.textContent('.write .ref')).includes('김철수')) throw new Error('not answering'); }), ALL],
  ['chat-swipe-short', then(room, (p) => swipe(p, 40), async (p) => { if (await p.isVisible('.write .ref')) throw new Error('answers too early'); if (await p.evaluate(() => [...document.querySelectorAll('.line')].some((e) => e.style.transform))) throw new Error('did not go back'); }), USUAL],
  ['chat-typing', then(room, (p) => p.evaluate(() => window.__emit('chat-typing', { conn: 'c1', room: 'team', account: 'kim' })), (p) => p.waitForSelector('.dots')), USUAL],
  ['chat-me-typing', then(room, (p) => p.evaluate(() => window.__emit('chat-typing', { conn: 'c1', room: 'team', account: 'me' })), async (p) => { if (await p.locator('.dots').count()) throw new Error('shows my own typing'); }), USUAL],
  ['chat-picture', then(room, (p) => p.locator('.pic').first().scrollIntoViewIfNeeded(), async (p) => { if (!await p.evaluate(() => document.querySelector('.pic').naturalWidth)) throw new Error('no thumbnail'); }), USUAL],
  ['chat-direct', then(tab(1), click('.roomrow >> nth=2'), (p) => p.waitForSelector('.line')), ALL],
  ['chat-album', then(album, (p) => p.locator('.grid').last().scrollIntoViewIfNeeded()), ALL, { album: true }],
  ['chat-links', album, ALL, { album: true }],
  ['chat-look-search', then(album, click('[aria-label="대화 검색"]'), (p) => p.fill('.look input', '이야기 1'), (p) => p.waitForSelector('.hit mark')), ALL, { album: true }],
  ['chat-look-goto', then(album, click('[aria-label="대화 검색"]'), (p) => p.fill('.look input', '이야기 2'), (p) => p.waitForSelector('.hit mark'), click('.hit >> nth=-1'), (p) => p.waitForSelector('.line.flash')), USUAL, { album: true }],
  ...[1, 2, 3].map((i) => [`chat-media-${i}`, then(album, click('[aria-label="채팅방 정보"]'), click('text=이미지, 비디오, 링크'), (p) => p.waitForTimeout(200), click(`.look-tabs button >> nth=${i - 1}`), (p) => p.waitForTimeout(250)), ALL, { album: true }]),
  ['chat-video', then(album, click('[aria-label="채팅방 정보"]'), click('text=이미지, 비디오, 링크'), (p) => p.waitForTimeout(200), click('.look-tabs button >> nth=1'), click('.tile >> nth=0')), USUAL, { album: true }],
  ['chat-viewer', then(album, (p) => p.locator('.grid').last().scrollIntoViewIfNeeded(), click('.grid >> nth=-1 >> .pic >> nth=1'), (p) => p.waitForSelector('.viewer')), ALL, { album: true }],
  ['chat-find', then(tab(1), (p) => p.fill('#search', '배포'), (p) => p.waitForSelector('.hit')), ALL, { album: true }],
  ['chat-offline', room, USUAL, { conn: { state: 'connecting' }, down: true }],
  ['oled', null, USUAL, { theme: 'oled' }],
  ['oled-room', room, USUAL, { theme: 'oled' }],
  ['oled-settings', settings, USUAL, { theme: 'oled' }],
  ['dark-room', room, USUAL, { theme: 'dark' }],
  ['dark-settings', settings, USUAL, { theme: 'dark' }],
  ['start-tab', async (p) => { if (await p.textContent('.top h1') !== '채팅') throw new Error('opens on another tab'); }, USUAL, { settings: { start_tab: 'chat' } }],
  ['chat-times', then(room, (p) => swipe(p, -90)), ALL],
  ['chat-menu', then(room, (p) => p.evaluate(() => { const e = [...document.querySelectorAll('.line.me')].pop(); e.dispatchEvent(new Event('touchstart')); }), (p) => p.waitForSelector('.menu')), USUAL],
  ['chat-file', then(room, click('.fcard >> nth=0')), USUAL],
  ['chat-info', then(room, click('[aria-label="채팅방 정보"]')), ALL],
  ['chat-new', then(tab(1), click('.fab'), click('.picklist .row >> nth=0'), click('.picklist .row >> nth=1')), ALL],
  ['notes', tab(2), ALL],
  ['notes-sent', then(tab(2), click('text=보낸 함')), USUAL],
  ['notes-read', then(tab(2), click('.stage .row >> nth=1')), ALL],
  ['notes-stranger', then(tab(2), click('.stage .row >> nth=2')), [[320, 568]]],
  ['notes-write', then(tab(2), click('.stage .row >> nth=1'), click('text=답장 >> nth=-1')), ALL],
  ['notes-failed', then(tab(2), click('.stage .row >> nth=1'), click('text=답장 >> nth=-1'), click('text=보내기')), USUAL],
  ['picker', then(tab(2), click('.fab'), click('.layer .row >> nth=1')), ALL],
  ['popup', (p) => p.evaluate(() => window.__TAURI__.core.invoke('messages').then((m) => window.__emit('message', { message: m.inbox[1], popup: true }))), ALL],
  ['banner', (p) => p.evaluate(() => window.__emit('chat-incoming', { conn: 'c1', room: 'team', title: '배포 준비', from: '김철수', text: '네, 준비됐습니다. 그런데 한 가지만 더 확인하고 싶은 게 있습니다' })), USUAL],
  ['groups', tab(3), ALL],
  ['groups-menu', then(tab(3), click('[aria-label="더 보기"]')), USUAL],
  ['groups-name', then(tab(3), click('[aria-label="더 보기"]'), click('text=편집'), click('text=확인 (3)')), USUAL],
  ['share', null, ALL, { share: true }],
  ['settings', settings, ALL, { keys: true }],
  ['settings-end', then(settings, (p) => p.evaluate(() => { document.querySelectorAll('details').forEach((d) => { d.open = true; }); const s = document.querySelector('.layer .scroll'); s.scrollTop = 9999; })), [[320, 568]]],
  ['profile', then(settings, click('.card >> nth=0')), USUAL],
  ['error', null, [[320, 568]], { conn: { state: 'error', message: '서버에 연결할 수 없습니다: Connection refused (os error 111)' } }],
  ['blocked', null, [[320, 568]], { conn: { state: 'pending', message: '가입 신청이 접수되었습니다. 관리자 승인을 기다리는 중입니다' }, blocked: true }],
  ['setup-1', null, ALL, { setup: true }],
  ['setup-2', setup(1), [[320, 568]], { setup: true, selfsigned: true }],
  ['setup-3', setup(2), ALL, { setup: true }],
  ['setup-sso', setup(3), ALL, { setup: true }],
];

const b = await launch();
let bad = 0;
let n = 0;
for (const [name, act, sizes, mock] of CASES) {
  if (process.env.ONLY && !new RegExp(`^${process.env.ONLY}`).test(name)) continue;
  for (const [width, height] of sizes) {
    for (const scheme of ['light', 'dark']) {
      const page = await b.newPage({ viewport: { width, height }, colorScheme: scheme, reducedMotion: 'reduce', locale: 'ko-KR', hasTouch: true, isMobile: true });
      const errors = [];
      page.on('pageerror', (e) => errors.push(`script error: ${e.message}`));
      page.on('console', (m) => { if (m.type() === 'error') errors.push(`console: ${m.text()}`); });
      page.setDefaultTimeout(4000);
      await page.addInitScript(`window.__MOCK=${JSON.stringify(mock || {})};`);
      for (const f of ['mock.js', 'mock-mobile.js']) await page.addInitScript({ path: path.join(root, 'tests/ui', f) });
      await page.goto(`file://${root}/mobile/ui/index.html`);
      // As on Android: a status bar and a gesture bar.
      await page.evaluate(() => window.__pmInsets(24, 20, 0, 0, 0));
      await page.waitForTimeout(200);
      try { await act?.(page); } catch (e) { errors.push(`steps: ${e.message.split('\n')[0]}`); }
      await page.waitForTimeout(150);
      errors.push(...(await page.evaluate(audit, { touch: true })));
      await page.screenshot({ path: path.join(out, `${name}-${width}-${scheme}.png`) });
      n++;
      if (errors.length) { bad++; console.log(`✗ ${name} ${width}x${height} ${scheme}\n   ${[...new Set(errors)].slice(0, 8).join('\n   ')}`); }
      await page.close();
    }
  }
}
await b.close();
console.log(`${n} screens, ${bad} with problems`);
process.exit(bad ? 1 : 0);
