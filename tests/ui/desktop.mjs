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
const album = async (p) => { await p.click('.roomrow:has-text("최수진") >> nth=0'); await p.waitForSelector('.line'); await p.waitForTimeout(250); };
const atEnd = (p) => p.evaluate(() => { const l = document.querySelector('.log'); return l.scrollHeight - l.clientHeight - l.scrollTop < 2; });
const mustBeAtEnd = async (p, when) => { if (!await atEnd(p)) throw new Error(`not at the newest message: ${when}`); };
const reads = (p) => p.evaluate(() => window.__calls.filter((c) => c[0] === 'chat_read').map((c) => c[1].seq).pop() || 0);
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
  // Opening a room shows the newest message, also after having scrolled up and been elsewhere.
  ['chat-newest', tab('chat'), MAIN, async (p) => {
    await album(p); await mustBeAtEnd(p, 'opened');
    await p.hover('.log'); await p.mouse.wheel(0, -700); await p.waitForTimeout(150);
    if (await atEnd(p)) throw new Error('did not scroll');
    await p.click('.tabs button >> nth=0'); await p.waitForTimeout(80); await p.click('.tabs button >> nth=1'); await p.waitForTimeout(250);
    await mustBeAtEnd(p, 'back from another tab');
    await p.click('.tabs button >> nth=0'); await p.evaluate(() => window.__say('album', 'choi', '새 메시지\n두 줄')); await p.waitForTimeout(100); await p.click('.tabs button >> nth=1'); await p.waitForTimeout(250);
    await mustBeAtEnd(p, 'a message came meanwhile');
  }, { album: true }],
  // The time: beside one line, below anything higher, once for messages of the same minute.
  ['chat-times', tab('chat'), MAIN, async (p) => {
    await album(p);
    const bad = await p.evaluate(() => [...document.querySelectorAll('.line[data-id]')].filter((l) => l.querySelector('.meta').textContent).filter((l) => {
      const m = l.querySelector('.meta').getBoundingClientRect(), all = [...l.querySelectorAll('.stack > :not(.meta, .name)')], k = all.at(-1).getBoundingClientRect();
      const tall = all.length > 1 || k.height > 45;
      return tall ? m.top < k.bottom - 1 : Math.abs(m.bottom - k.bottom) > 6 || (m.left < k.right && m.right > k.left);
    }).map((l) => l.textContent.slice(0, 30)));
    if (bad.length) throw new Error(`time in the wrong place: ${bad}`);
    const two = await p.evaluate(() => [...document.querySelectorAll('.line.me .meta')].slice(-2).map((m) => m.textContent));
    if (two[0] || !two[1]) throw new Error(`times of one minute: ${two}`);
  }, { album: true }],
  // Nobody at the computer: nothing is read; someone is again: all of it.
  ['chat-away', tab('chat'), [[700, 520]], async (p) => {
    await album(p);
    await p.evaluate(() => { Use.limit = 1200; }); await p.waitForTimeout(3000);
    const seq = await p.evaluate(() => window.__say('album', 'choi', '자리에 있나요?')); await p.waitForTimeout(200);
    if (await reads(p) >= seq) throw new Error('read while away');
    if ((await p.evaluate(() => window.__calls.filter((c) => c[0] === 'chat_viewing').pop()))[1].room) throw new Error('counts as on screen while away');
    await p.mouse.move(300, 300); await p.mouse.move(320, 320); await p.waitForTimeout(200);
    if (await reads(p) !== seq) throw new Error('not read when back');
  }, { album: true }],
  ['chat-paste', tab('chat'), [[700, 520]], async (p) => {
    await album(p);
    const paste = (sel, types) => p.evaluate(([s, t]) => { const d = new DataTransfer(); for (const [k, v] of Object.entries(t)) if (k === 'text') d.setData('text/plain', v); else d.items.add(new File(['x'.repeat(50)], k, { type: v })); return !document.querySelector(s).dispatchEvent(new ClipboardEvent('paste', { clipboardData: d, bubbles: true, cancelable: true })); }, [sel, types]);
    const chips = async () => { await p.waitForTimeout(80); return p.locator('.fchip').count(); };
    if (!await paste('.write textarea', { 'image.png': 'image/png' }) || await chips() !== 1) throw new Error('a picture is not attached');
    if (!(await p.textContent('.fchip')).includes('붙여넣은 이미지')) throw new Error('name');
    await paste('.log', { 'image.png': 'image/png' }); if (await chips() !== 2) throw new Error('without the cursor in the text');
    await paste('.write textarea', { 'a.pdf': 'application/pdf', text: 'a.pdf' }); if (await chips() !== 3) throw new Error('a copied file');
    if (await paste('.write textarea', { 'image.png': 'image/png', text: '셀 1\t셀 2' }) || await chips() !== 3) throw new Error('cells of a table are text');
    if (await paste('.write textarea', { text: '그냥 글' }) || await chips() !== 3) throw new Error('text');
    await paste('.write textarea', {}); if (await chips() !== 4) throw new Error('what only the app can read');
  }, { album: true, native: true }],
  ['compose-paste', { v: 'compose', to: ['k1'], files: [], reply: null }, [[480, 480]], async (p) => {
    await p.evaluate(() => { const d = new DataTransfer(); d.items.add(new File(['x'], 'image.png', { type: 'image/png' })); document.querySelector('textarea').dispatchEvent(new ClipboardEvent('paste', { clipboardData: d, bubbles: true, cancelable: true })); });
    await p.waitForSelector('.file');
  }],
  ['chat-look-search', tab('chat'), MAIN, async (p) => {
    await album(p); await p.keyboard.press(process.platform === 'darwin' ? 'Meta+f' : 'Control+f'); await p.fill('.look input', '이야기 1'); await p.waitForSelector('.hit mark');
  }, { album: true, partial: true }],
  ['chat-look-goto', tab('chat'), [[940, 660]], async (p) => {
    await album(p); await p.keyboard.press(process.platform === 'darwin' ? 'Meta+f' : 'Control+f'); await p.fill('.look input', '이야기 2'); await p.waitForSelector('.hit mark'); await p.click('.hit >> nth=-1');
    await p.waitForSelector('.line.flash'); await p.waitForTimeout(150);
    const seen = (t) => p.evaluate((x) => { const e = [...document.querySelectorAll('.line .bubble')].find((b) => b.textContent === x); if (!e) return false; const r = e.getBoundingClientRect(); return r.top > 0 && r.bottom < innerHeight; }, t);
    if (!await seen('지난 이야기 2')) throw new Error('not shown');
    // On to the newest by scrolling, and back at once.
    for (let i = 0; i < 12 && !await atEnd(p); i++) { await p.mouse.move(600, 300); await p.mouse.wheel(0, 2500); await p.waitForTimeout(80); }
    if (!await seen('한 줄')) throw new Error('scrolling down does not reach the newest');
    await p.evaluate(() => window.__say('album', 'choi', '끝에 붙는 말')); await p.waitForTimeout(120);
    if (!await seen('끝에 붙는 말')) throw new Error('new messages do not follow');
  }, { album: true }],
  ['chat-find-all', tab('chat'), MAIN, async (p) => {
    await p.fill('.find input', '배포'); await p.waitForSelector('.hit'); await p.click('.hit >> nth=0'); await p.waitForSelector('.line.flash'); await p.waitForTimeout(100);
  }, { album: true }],
  ['chat-find-list', tab('chat'), MAIN, async (p) => { await p.fill('.find input', '배포'); await p.waitForSelector('.hit'); }, { album: true }],
  ...['이미지', '비디오', '링크'].map((t, i) => [`chat-media-${i + 1}`, tab('chat'), MAIN, async (p) => {
    await album(p); await p.click('[aria-label="채팅방 정보"]'); await p.click('text=이미지, 비디오, 링크'); await p.click(`.look-tabs >> text=${t}`); await p.waitForTimeout(300);
    if (i) return;
    const bad = await p.evaluate(() => { const t = [...document.querySelectorAll('.tile.four')]; return t.length < 4 ? 'none' : t.filter((e) => { const r = e.getBoundingClientRect(); return [...e.querySelectorAll('img')].some((x) => { const q = x.getBoundingClientRect(); return q.width < 20 || q.right > r.right + 1 || q.bottom > r.bottom + 1 || q.width * q.height > r.width * r.height * 0.55; }); }).length; });
    if (bad) throw new Error(`bundles are not shown as such: ${bad}`);
  }, { album: true }]),
  ['chat-viewer', tab('chat'), [[940, 660], [360, 420]], async (p) => {
    await album(p); await p.locator('.grid').last().scrollIntoViewIfNeeded(); await p.click('.grid >> nth=-1 >> .pic >> nth=1'); await p.waitForSelector('.viewer');
    await p.keyboard.press('ArrowRight'); if (!(await p.textContent('.under0')).includes('3/7')) throw new Error('arrow keys');
    await p.click('text=묶음 7장 모두 저장'); await p.waitForTimeout(60);
    if (JSON.stringify((await p.evaluate(() => window.__calls.find((c) => c[0] === 'chat_save_all')))[1].idxs) !== '[0,1,2,3,4,5,6]') throw new Error('not all saved');
  }, { album: true }],
  ['chat-album', tab('chat'), MAIN, async (p) => { await album(p); await p.locator('.grid').last().scrollIntoViewIfNeeded(); }, { album: true }],
  ['dark-album', tab('chat'), [[940, 660]], async (p) => { await album(p); await p.locator('.lcard').first().scrollIntoViewIfNeeded(); }, { album: true, theme: 'dark' }],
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
  ['update-none', { v: 'settings' }, [[720, 600], [420, 420]], click('[title="알림과 실행"]')],
  ...[['ready', { phase: 'ready', version: '0.5.1', notes: '- 채팅 검색이 빨라졌습니다\n- 오류 수정' }], ['loading', { phase: 'loading', version: '0.5.1', done: 3e6, total: 9e7 }], ['blocked', { phase: 'blocked', version: '1.0.0', blocked: ['다른 조직 · 오래된 릴레이'] }], ['manual', { phase: 'ready', manual: true, version: '0.5.1' }]].flatMap(([n, update]) => [
    [`update-${n}`, { v: 'settings' }, [[720, 600], [420, 420]], async (p) => { await p.click('[title="알림과 실행"]'); await p.locator('text=받을 서버').scrollIntoViewIfNeeded(); }, { update }],
    [`update-${n}-main`, tab('people'), [[440, 780], [360, 420]], async (p) => { if (await p.isVisible('.news') !== ['blocked', 'manual'].includes(n)) throw new Error('news'); }, { update }]]),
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
