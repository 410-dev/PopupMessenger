'use strict';
// Shared by the desktop and mobile pages (mobile/sync-ui.mjs copies it).
const T = window.__TAURI__;
const invoke = T.core.invoke;
const listen = T.event.listen;

// Tiny DOM helper. Strings become text nodes, so message content is never parsed as HTML.
function h(tag, attrs, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (k === 'class') e.className = v;
    else if (k.startsWith('on')) { if (v) e.addEventListener(k.slice(2), v); }
    else if (k in e && (typeof v !== 'string' || k === 'value')) e[k] = v; // textarea ignores the value attribute
    else if (v != null && v !== false) e.setAttribute(k, v);
  }
  put(e, ...kids);
  return e;
}
/** Replaces an element's children, skipping null, false and ''. */
function put(el, ...kids) {
  el.replaceChildren(...kids.flat(Infinity).filter((c) => c != null && c !== false && c !== '').map((c) => (c instanceof Node ? c : String(c))));
}

// ---------- motion
const still = matchMedia('(prefers-reduced-motion: reduce)');
/** Animates like something on a spring: past the end, and back. `make(v)` gives the style
    at v, which goes from 0 to 1 and a little beyond; `bounce` 0 (none) to 1. */
function spring(el, make, { ms = 460, bounce = 0.5 } = {}) {
  if (still.matches || !el.animate) return null;
  const damp = 1 - 0.62 * bounce; // damping ratio
  const w = 7.2 / damp; // settled (e^-7.2) at the end
  const wd = w * Math.sqrt(Math.max(1e-6, 1 - damp * damp));
  const frames = [];
  for (let i = 0; i <= 30; i++) {
    const t = i / 30;
    frames.push(make(i === 30 ? 1 : 1 - Math.exp(-damp * w * t) * (Math.cos(wd * t) + (damp * w / wd) * Math.sin(wd * t))));
  }
  return el.animate(frames, { duration: ms, easing: 'linear' });
}

// Icons (Feather, MIT). Static markup only.
const ICONS = {
  users: '<path d="M17 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><path d="M23 21v-2a4 4 0 0 0-3-3.87"/><path d="M16 3.13a4 4 0 0 1 0 7.75"/>',
  chat: '<path d="M21 11.5a8.38 8.38 0 0 1-.9 3.8 8.5 8.5 0 0 1-7.6 4.7 8.38 8.38 0 0 1-3.8-.9L3 21l1.9-5.7a8.38 8.38 0 0 1-.9-3.8 8.5 8.5 0 0 1 4.7-7.6 8.38 8.38 0 0 1 3.8-.9h.5a8.48 8.48 0 0 1 8 8v.5z"/>',
  note: '<path d="M4 4h16c1.1 0 2 .9 2 2v12c0 1.1-.9 2-2 2H4c-1.1 0-2-.9-2-2V6c0-1.1.9-2 2-2z"/><polyline points="22,6 12,13 2,6"/>',
  group: '<polygon points="12 2 2 7 12 12 22 7 12 2"/><polyline points="2 17 12 22 22 17"/><polyline points="2 12 12 17 22 12"/>',
  gear: '<circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/>',
  pen: '<path d="M12 20h9"/><path d="M16.5 3.5a2.121 2.121 0 0 1 3 3L7 19l-4 1 1-4L16.5 3.5z"/>',
  search: '<circle cx="11" cy="11" r="8"/><line x1="21" y1="21" x2="16.65" y2="16.65"/>',
  send: '<line x1="12" y1="19" x2="12" y2="5"/><polyline points="5 12 12 5 19 12"/>',
  out: '<line x1="22" y1="2" x2="11" y2="13"/><polygon points="22 2 15 22 11 13 2 9 22 2"/>',
  inbox: '<polyline points="22 12 16 12 14 15 10 15 8 12 2 12"/><path d="M5.45 5.11L2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z"/>',
  back: '<polyline points="15 18 9 12 15 6"/>',
  right: '<polyline points="9 18 15 12 9 6"/>',
  down: '<polyline points="6 9 12 15 18 9"/>',
  plus: '<line x1="12" y1="5" x2="12" y2="19"/><line x1="5" y1="12" x2="19" y2="12"/>',
  x: '<line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/>',
  more: '<circle cx="12" cy="12" r="1"/><circle cx="19" cy="12" r="1"/><circle cx="5" cy="12" r="1"/>',
  refresh: '<polyline points="23 4 23 10 17 10"/><path d="M20.49 15a9 9 0 1 1-2.12-9.36L23 10"/>',
  clip: '<path d="M21.44 11.05l-9.19 9.19a6 6 0 0 1-8.49-8.49l9.19-9.19a4 4 0 0 1 5.66 5.66l-9.2 9.19a2 2 0 0 1-2.83-2.83l8.49-8.48"/>',
  file: '<path d="M13 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9z"/><polyline points="13 2 13 9 20 9"/>',
  check: '<polyline points="20 6 9 17 4 12"/>',
  trash: '<polyline points="3 6 5 6 21 6"/><path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6m3 0V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/>',
  reply: '<polyline points="9 14 4 9 9 4"/><path d="M20 20v-7a4 4 0 0 0-4-4H4"/>',
  copy: '<rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/>',
  save: '<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" y1="15" x2="12" y2="3"/>',
  share: '<path d="M4 12v8a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-8"/><polyline points="16 6 12 2 8 6"/><line x1="12" y1="2" x2="12" y2="15"/>',
  pop: '<path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/><polyline points="15 3 21 3 21 9"/><line x1="10" y1="14" x2="21" y2="3"/>',
  lock: '<rect x="3" y="11" width="18" height="11" rx="2"/><path d="M7 11V7a5 5 0 0 1 10 0v4"/>',
  mute: '<path d="M13.73 21a2 2 0 0 1-3.46 0"/><path d="M18.63 13A17.89 17.89 0 0 1 18 8"/><path d="M6.26 6.26A5.86 5.86 0 0 0 6 8c0 7-3 9-3 9h14"/><path d="M18 8a6 6 0 0 0-9.33-5"/><line x1="1" y1="1" x2="23" y2="23"/>',
  bell: '<path d="M18 8A6 6 0 0 0 6 8c0 7-3 9-3 9h18s-3-2-3-9"/><path d="M13.73 21a2 2 0 0 1-3.46 0"/>',
  invite: '<path d="M16 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2"/><circle cx="8.5" cy="7" r="4"/><line x1="20" y1="8" x2="20" y2="14"/><line x1="23" y1="11" x2="17" y2="11"/>',
  exit: '<path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4"/><polyline points="16 17 21 12 16 7"/><line x1="21" y1="12" x2="9" y2="12"/>',
  palette: '<circle cx="12" cy="12" r="9"/><path d="M12 3a9 9 0 0 1 0 18z" fill="currentColor"/>',
  layout: '<rect x="3" y="3" width="18" height="18" rx="2"/><line x1="3" y1="9" x2="21" y2="9"/><line x1="9" y1="21" x2="9" y2="9"/>',
  device: '<rect x="2" y="3" width="20" height="14" rx="2"/><line x1="8" y1="21" x2="16" y2="21"/><line x1="12" y1="17" x2="12" y2="21"/>',
  server: '<rect x="2" y="2" width="20" height="8" rx="2"/><rect x="2" y="14" width="20" height="8" rx="2"/><line x1="6" y1="6" x2="6.01" y2="6"/><line x1="6" y1="18" x2="6.01" y2="18"/>',
  image: '<rect x="3" y="3" width="18" height="18" rx="2"/><circle cx="8.5" cy="8.5" r="1.5"/><polyline points="21 15 16 10 5 21"/>',
  film: '<rect x="2" y="5" width="14" height="14" rx="2"/><polygon points="23 7 16 12 23 17 23 7"/>',
  play: '<polygon points="6 4 20 12 6 20 6 4" fill="currentColor"/>',
  link: '<path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/>',
  update: '<path d="M21 12a9 9 0 1 1-3-6.7"/><polyline points="21 3 21 8 16 8"/><polyline points="12 8 12 13 15 15"/>',
  folder: '<path d="M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z"/>',
};
function ic(name, px = 18) {
  const s = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  for (const [k, v] of Object.entries({ viewBox: '0 0 24 24', width: px, height: px, fill: 'none', stroke: 'currentColor',
    'stroke-width': 2, 'stroke-linecap': 'round', 'stroke-linejoin': 'round', 'aria-hidden': 'true' })) s.setAttribute(k, v);
  s.innerHTML = ICONS[name];
  return s;
}
const iconBtn = (name, title, onclick, extra = {}) =>
  h('button', { type: 'button', title, 'aria-label': title, onclick, ...extra, class: `icon ${extra.class || ''}` }, ic(name, extra.px || 18));

const size = (n) => {
  const u = ['B', 'KB', 'MB', 'GB', 'TB'];
  let i = 0;
  while (n >= 1024 && i < u.length - 1) { n /= 1024; i++; }
  return i ? `${n.toFixed(1)} ${u[i]}` : `${n} B`;
};
const clock = (ts) => new Date(ts).toLocaleTimeString('ko-KR', { hour: 'numeric', minute: '2-digit' });
const sameDay = (a, b) => new Date(a).toDateString() === new Date(b).toDateString();
/** For lists: the time today, then "어제", then the date. */
function time(ts) {
  const d = new Date(ts), now = new Date();
  if (sameDay(d, now)) return clock(ts);
  if (sameDay(d, now.getTime() - 86400000)) return '어제';
  return d.getFullYear() === now.getFullYear() ? `${d.getMonth() + 1}월 ${d.getDate()}일` : `${d.getFullYear()}. ${d.getMonth() + 1}. ${d.getDate()}.`;
}
const fullTime = (ts) => new Date(ts).toLocaleString('ko-KR', { dateStyle: 'medium', timeStyle: 'short' });
const dayName = (ts) => new Date(ts).toLocaleDateString('ko-KR', { year: 'numeric', month: 'long', day: 'numeric', weekday: 'long' });
const errText = (e) => String(e?.message || e || '오류');
/** An id the server accepts for a chat message. */
const newId = () => [...crypto.getRandomValues(new Uint8Array(12))].map((b) => b.toString(16).padStart(2, '0')).join('');
const base = (p) => p.split(/[\\/]/).pop();

// Reachability. Computers: blue = LAN, green = relay; phones only know the relay.
const STATE = {
  both: 'LAN과 릴레이에 온라인', lan: 'LAN에 온라인', relay: '릴레이로 온라인', online: '온라인',
  hold: '오프라인 · 접속하면 전달', dnd: '방해금지 · 알림 없이 전달', off: '오프라인',
};
const RANK = ['off', 'hold', 'dnd', 'online', 'relay', 'lan', 'both'];
const bestState = (states) => states.reduce((a, b) => (RANK.indexOf(b) > RANK.indexOf(a) ? b : a), 'off');
const dot = (state) => h('span', { class: `dot s-${state || 'off'}`, title: STATE[state] || STATE.off });
/** A letter on a color of its own, so the same person looks the same everywhere. */
function avatar(name, state, extra = '') {
  const s = (name || '?').trim();
  let hue = 0;
  for (const c of s) hue = (hue * 31 + c.codePointAt(0)) % 360;
  const e = h('div', { class: `avatar ${extra}`, 'aria-hidden': 'true' }, [...s][0]?.toUpperCase() || '?', state && dot(state));
  e.style.setProperty('--hue', hue);
  return e;
}
const count = (n, quiet) => n > 0 && h('span', { class: `count${quiet ? ' quiet' : ''}` }, n > 99 ? '99+' : n);
const blank = (icon, title, ...text) => h('div', { class: 'blank' }, ic(icon, 40), h('b', {}, title), text.map((t) => (t instanceof Node ? t : t && h('p', {}, t))));

// Splits text into text nodes and http(s) links. The link label is the normalized
// URL itself (IDN hosts show as xn--), so what you see is what opens; the backend
// re-validates before handing it to the browser.
function linkify(text) {
  const out = [];
  let last = 0;
  for (const m of text.matchAll(/https?:\/\/[^\s<>"'`]+/gi)) {
    const raw = m[0].replace(/[.,;:!?'")\]}>]+$/, '');
    let url;
    try { url = new URL(raw); } catch { continue; }
    if (url.username || url.password || !url.hostname) continue;
    out.push(text.slice(last, m.index));
    const href = url.href;
    const a = h('a', { title: href, role: 'link', tabindex: 0, onclick: () => invoke('open_url', { url: href }).catch((e) => { a.title = String(e); }) }, href);
    a.href0 = href;
    out.push(a);
    last = m.index + raw.length;
  }
  out.push(text.slice(last));
  return out;
}

const blobB64 = (blob) => new Promise((resolve, reject) => {
  const r = new FileReader();
  r.onload = () => resolve(String(r.result).slice(String(r.result).indexOf(',') + 1));
  r.onerror = () => reject(r.error);
  r.readAsDataURL(blob);
});

/** The pictures and files in a paste, or null if it is text (a spreadsheet's cells come
    with a picture of themselves). */
function pastedFiles(e) {
  const files = [...(e.clipboardData?.files || [])];
  if (!files.length) return null;
  // With files copied from a folder come their names.
  const nfc = (s) => s.normalize('NFC');
  const lines = e.clipboardData.getData('text/plain').split(/\r?\n/).map((l) => l.trim()).filter(Boolean);
  if (!lines.every((l) => files.some((f) => nfc(f.name) === nfc(base(l))))) return null;
  const d = new Date(), two = (n) => String(n).padStart(2, '0');
  const now = `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())} ${two(d.getHours())}.${two(d.getMinutes())}.${two(d.getSeconds())}`;
  // Pictures that were never files are all called "image.png".
  return files.map((f, i) => (f.name && !/^image\.\w+$/i.test(f.name) ? f
    : new File([f], `붙여넣은 이미지 ${now}${files.length > 1 ? ` (${i + 1})` : ''}.${(f.type.split('/')[1] || 'png').replace('jpeg', 'jpg').replace(/\W.*/, '')}`, { type: f.type })));
}
/** Takes files pasted into a page. `add(files)` gets File objects; `native` (optional)
    looks for them where the web view does not tell of them. */
function onPaste(e, add, native) {
  const files = pastedFiles(e);
  if (files) { e.preventDefault(); add(files); } else if (native && !e.clipboardData?.files.length && !e.clipboardData?.getData('text/plain')) native();
}

/** Whether the user is at the page. After a while without a key, the mouse or a finger
    they count as away: nothing is read then, and their phones are notified again. */
const Use = {
  away: false,
  limit: 180000,
  last: Date.now(),
  told: 0,
  watchers: new Set(),
  seen() {
    Use.last = Date.now();
    if (Use.last - Use.told > 5000 || Use.away) { Use.told = Use.last; invoke('used').then((ms) => { if (ms) Use.limit = ms; }, () => {}); }
    if (Use.away) Use.turn(false);
  },
  turn(away) { Use.away = away; Use.watchers.forEach((f) => f(away)); },
  check() { if (!Use.away && Date.now() - Use.last >= Use.limit) Use.turn(true); },
};
for (const e of ['pointerdown', 'keydown', 'wheel', 'touchstart']) document.addEventListener(e, Use.seen, { capture: true, passive: true });
{
  // The page moving under a still mouse also makes these.
  let at = '';
  document.addEventListener('pointermove', (e) => { const now = `${e.screenX},${e.screenY}`; if (at && at !== now) Use.seen(); at = now; }, { capture: true, passive: true });
}
setInterval(Use.check, 1000);

/** Enter while a Korean syllable is still being composed finishes the syllable only. */
const composing = (e) => e.isComposing || e.keyCode === 229;
