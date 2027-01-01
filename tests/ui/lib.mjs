// Finds the browser and checks a page's layout. PLAYWRIGHT: path of playwright(-core);
// CHROMIUM: path of the browser (else Playwright's own).
import { createRequire } from 'node:module';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

export const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT || 'playwright');
export const launch = () => chromium.launch({ executablePath: process.env.CHROMIUM || undefined, args: ['--no-sandbox', '--allow-file-access-from-files'] });

/** What is wrong with the layout on screen: things cut off, overlapping or too small to tap. */
export function audit({ touch }) {
  const out = [];
  const de = document.documentElement;
  if (de.scrollWidth > innerWidth + 1) out.push(`page scrolls sideways (${de.scrollWidth} > ${innerWidth})`);
  const name = (e) => `${e.tagName.toLowerCase()}.${[...e.classList].join('.')} "${(e.getAttribute('aria-label') || e.textContent || e.placeholder || '').trim().slice(0, 30)}"`;
  const seen = (e) => { if (e.closest('[inert]')) return false; const r = e.getBoundingClientRect(); const s = getComputedStyle(e); return r.width > 0 && r.height > 0 && s.visibility !== 'hidden' && s.display !== 'none' && e.checkVisibility({ opacityProperty: true, visibilityProperty: true }); };
  const top = [...document.querySelectorAll('.scrim, .float, .layer')].filter(seen).pop();
  const inTop = (e) => !top || top.contains(e);
  const scrolls = (e) => { for (let p = e.parentElement; p; p = p.parentElement) { const s = getComputedStyle(p); if (/(auto|scroll)/.test(s.overflowY + s.overflowX) && (p.scrollHeight > p.clientHeight + 1 || p.scrollWidth > p.clientWidth + 1)) return p; } return null; };
  for (const e of document.querySelectorAll('button, input, select, textarea, a, .bubble, .row, .chip, .tag, b')) {
    if (!seen(e) || !inTop(e)) continue;
    const r = e.getBoundingClientRect();
    if (r.left < -1 || r.right > innerWidth + 1) out.push(`outside the window sideways: ${name(e)} ${Math.round(r.left)}..${Math.round(r.right)}`);
    if (!scrolls(e) && (r.top < -1 || r.bottom > innerHeight + 1)) out.push(`outside the window: ${name(e)} ${Math.round(r.top)}..${Math.round(r.bottom)}`);
    // Text that does not fit its button.
    if (e.tagName === 'BUTTON' && e.scrollWidth > e.clientWidth + 2 && getComputedStyle(e).textOverflow !== 'ellipsis' && !e.querySelector('.cut')) out.push(`text does not fit: ${name(e)}`);
    if (touch && e.tagName === 'BUTTON' && Math.min(r.width, r.height) < 32) out.push(`too small to tap: ${name(e)} ${Math.round(r.width)}x${Math.round(r.height)}`);
  }
  for (const e of document.querySelectorAll('*')) {
    if (!seen(e) || !/(auto|scroll)/.test(getComputedStyle(e).overflowY)) continue;
    if (e.scrollWidth > e.clientWidth + 1 && getComputedStyle(e).overflowX !== 'hidden') out.push(`scrolls sideways: ${name(e)} ${e.scrollWidth} > ${e.clientWidth}`);
  }
  for (const e of document.querySelectorAll('.cut')) {
    if (seen(e) && inTop(e) && e.scrollWidth > e.clientWidth + 1 && e.clientWidth < 44) out.push(`cut to nothing: ${name(e)} ${e.clientWidth}px`);
  }
  // A search box is as high as its field, whatever it is in.
  for (const e of document.querySelectorAll('.find')) if (seen(e) && e.offsetHeight > (e.querySelector('input')?.offsetHeight || 0) + 2) out.push(`dead space: ${name(e)} is ${e.offsetHeight}px high`);
  // Buttons on top of each other.
  const bs = [...document.querySelectorAll('button')].filter((b) => seen(b) && inTop(b)).map((b) => [b, b.getBoundingClientRect()]);
  bs.forEach(([a, x], i) => bs.slice(i + 1).forEach(([b, y]) => {
    if (a.contains(b) || b.contains(a) || a.closest('.acts, .jump') || b.closest('.acts, .jump') || (scrolls(a) !== scrolls(b))) return;
    const w = Math.min(x.right, y.right) - Math.max(x.left, y.left), t = Math.min(x.bottom, y.bottom) - Math.max(x.top, y.top);
    if (w > 2 && t > 2) out.push(`overlap: ${name(a)} and ${name(b)}`);
  }));
  // Text contrast (WCAG AA), against the nearest solid background.
  const rgb = (c) => { const m = c.match(/[\d.]+/g)?.map(Number) || [0, 0, 0, 0]; return c.startsWith('color(') ? [m[0] * 255, m[1] * 255, m[2] * 255, m[3] ?? 1] : [m[0], m[1], m[2], m[3] ?? 1]; };
  const lum = (c) => { const f = (v) => { v /= 255; return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; }; return 0.2126 * f(c[0]) + 0.7152 * f(c[1]) + 0.0722 * f(c[2]); };
  const poor = new Set();
  for (const e of document.querySelectorAll('#app *, .scrim *, .float *, #layers *')) {
    if (!seen(e) || !inTop(e) || ![...e.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim()) || e.closest(':disabled, .dim, [aria-hidden=true]')) continue;
    let bg = [255, 255, 255, 1];
    for (let p = e; p; p = p.parentElement) { const c = rgb(getComputedStyle(p).backgroundColor); if (c[3] > 0.95) { bg = c; break; } }
    const s = getComputedStyle(e);
    const [a, b] = [lum(rgb(s.color)), lum(bg)].sort((x, y) => y - x);
    const ratio = (a + 0.05) / (b + 0.05);
    if (ratio < (parseFloat(s.fontSize) >= 18 ? 3 : 4.4)) poor.add(`low contrast ${ratio.toFixed(1)}: ${name(e)}`);
  }
  return [...new Set(out), ...poor];
}
