// What moves, with animations on: the phone page against the made-up backend.
//   node tests/ui/motion.mjs
import path from 'node:path';
import '../../mobile/sync-ui.mjs';
import { launch, root } from './lib.mjs';

const b = await launch();
let bad = 0;
const check = (what, ok, info = '') => { if (!ok) bad++; console.log(`${ok ? '✓' : '✗'} ${what} ${info}`); };
const page = await b.newPage({ viewport: { width: 412, height: 915 }, hasTouch: true, isMobile: true, locale: 'ko-KR' });
page.on('pageerror', (e) => check('no script errors', false, e.message));
page.setDefaultTimeout(4000);
for (const f of ['mock.js', 'mock-mobile.js']) await page.addInitScript({ path: path.join(root, 'tests/ui', f) });
await page.goto(`file://${root}/mobile/ui/index.html`);
await page.waitForSelector('nav.tabs');

let ms = await page.evaluate(() => { document.querySelectorAll('nav.tabs button')[1].click(); return Math.max(0, ...document.querySelector('.stage > .scroll').getAnimations().map((x) => x.effect.getComputedTiming().endTime)); });
check('a tab slides in within 0.3 s', ms > 0 && ms <= 300, `${ms} ms`);
await page.waitForTimeout(320);
await page.click('.roomrow >> nth=0');
await page.waitForSelector('.layer');
ms = await page.evaluate(() => Math.max(0, ...[document.querySelector('.layer'), document.getElementById('app')].flatMap((e) => e.getAnimations()).map((x) => x.effect.getComputedTiming().endTime)));
check('a room slides in within 0.3 s', ms > 0 && ms <= 300, `${ms} ms`);
await page.waitForSelector('.line');
await page.waitForTimeout(600);

// A pulled message springs back past where it was.
const box = await page.locator('.line.first:not(.me) .bubble').last().boundingBox();
const [x, y] = [box.x + 40, box.y + box.height / 2];
await page.mouse.move(x, y);
await page.mouse.down();
for (let i = 1; i <= 8; i++) await page.mouse.move(x + i * 11, y);
const h0 = await page.evaluate(() => document.querySelector('.write .box').offsetHeight);
await page.evaluate(() => {
  window.__seen = [];
  const e = [...document.querySelectorAll('.line.first:not(.me)')].pop(), w = document.querySelector('.write .box');
  const t0 = performance.now();
  const tick = () => { window.__seen.push([new DOMMatrix(getComputedStyle(e).transform).e, w.offsetHeight]); if (performance.now() - t0 < 1200) requestAnimationFrame(tick); };
  tick();
});
await page.mouse.up();
await page.waitForTimeout(1300);
const seen = await page.evaluate(() => window.__seen);
const xs = seen.map((s) => s[0]), hs = seen.map((s) => s[1]);
check('the message follows the finger', Math.max(...xs) > 50, `${Math.max(...xs).toFixed(0)} px`);
check('and springs back past its place', Math.min(...xs) < -1 && xs.at(-1) === 0, `${Math.min(...xs).toFixed(1)} px`);
check('it is being answered', (await page.textContent('.write .ref')).includes('준비됐습니다'));
check('the box springs higher', hs.at(-1) > h0 + 30 && Math.max(...hs) > hs.at(-1), `${h0} → ${Math.max(...hs)} → ${hs.at(-1)} px`);
const end = () => page.evaluate(() => { const l = document.querySelector('.log'); return l.scrollHeight - l.scrollTop - l.clientHeight; });
check('the newest message stays in view', await end() < 3, `${await end()} px away`);

// Lines typed one after the other.
await page.fill('.write textarea', '한 줄\n두 줄\n세 줄');
await page.waitForTimeout(100);
await page.evaluate(() => window.__pmInsets(24, 0, 0, 0, 300));
await page.waitForTimeout(700);
check('still so with the keyboard open', await end() < 3, `${await end()} px away`);
check('nothing is cut off in the box', await page.evaluate(() => { const t = document.querySelector('.write textarea'); return t.scrollHeight <= t.clientHeight + 1 && !document.querySelector('.write .box.moving'); }));

// Sending: one pop, though the room is drawn several times.
const n = await page.locator('.line').count();
await page.click('.round.go');
await page.waitForTimeout(60);
check('a sent message pops in', await page.locator('.line.new').count() === 1);
await page.waitForTimeout(700);
await page.evaluate(() => window.__emit('chat', {}));
await page.waitForTimeout(150);
check('only once', await page.locator('.line.new').count() === 0 && await page.locator('.line').count() === n + 1);

// Typing, and gone when the message comes.
await page.evaluate(() => window.__emit('chat-typing', { conn: 'c1', room: 'team', account: 'kim' }));
await page.waitForSelector('.dots');
check('the typing bubble is in view', await end() < 3);
await page.waitForTimeout(4700);
check('and goes away', await page.locator('.dots').count() === 0);

// Closing.
await page.click('[aria-label="뒤로"]');
await page.waitForTimeout(330);
check('a closed room is gone within 0.3 s', await page.locator('.layer').count() === 0);
await b.close();
process.exit(bad ? 1 : 0);
