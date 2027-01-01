'use strict';
// Looking back in chats, shared by the desktop and mobile pages: searching, what was shared
// in a room, pictures at full size, and the stills of videos. Searches only what is on this
// device (src-tauri/src/history.rs). Besides what chat.js needs, the page provides
//   ChatHost.panel(el, room)  shows a page of its own over the room; returns close()

const VIDEO = /\.(mp4|m4v|mov|webm|mkv|avi|wmv|3gp|mpe?g)$/i; // as in history.rs
const isVideo = (f) => VIDEO.test(f.name);
const fold = (s) => s.normalize('NFC').toLowerCase();
const searchWords = (q) => fold(q).split(/\s+/).filter(Boolean);

/** Messages with all the words, the latest first: in one room, or everywhere. */
async function findMessages(q, { conn = '', room = '', before } = {}) {
  const [a, b] = await Promise.all([
    conn === LAN ? [] : invoke('chat_search', { conn, room, q, before }),
    ChatHost.lan && (!conn || conn === LAN) ? invoke('lan_chat_search', { room, q, before }) : [],
  ]);
  return [...a, ...b].sort((x, y) => y.ts - x.ts).slice(0, 60);
}

/** The part of a text around the first word found, with the words marked. */
function marked(text, words) {
  const t = text.normalize('NFC').replace(/\s+/g, ' ').trim();
  const low = t.toLowerCase();
  const hits = low.length === t.length ? words.map((w) => low.indexOf(w)).filter((i) => i >= 0) : [];
  if (!hits.length) return [t.slice(0, 160)];
  const from = Math.max(0, Math.min(...hits) - 24);
  const to = Math.min(t.length, from + 180);
  const out = [from > 0 && '…'];
  for (let i = from; i < to;) {
    const next = words.map((w) => [low.indexOf(w, i), w.length]).filter((x) => x[0] >= 0 && x[0] < to).sort((a, b) => a[0] - b[0] || b[1] - a[1])[0];
    if (!next) { out.push(t.slice(i, to)); break; }
    out.push(t.slice(i, next[0]), h('mark', {}, t.slice(next[0], next[0] + next[1])));
    i = next[0] + next[1];
  }
  return out;
}

/** A message that was found. `where`: say in which room. */
function hitRow(x, words, where, onclick) {
  const r = Chat.room(x.conn, x.room);
  const name = r ? writer(r, x) : x.from_name;
  const text = [x.text, ...x.files].filter(Boolean).join(' · ');
  return h('div', { class: 'row hit', role: 'button', tabindex: 0, onclick, onkeydown: (e) => { if (e.key === 'Enter') onclick(); } },
    where && r ? roomAvatar(r) : avatar(name),
    h('div', { class: 'main' }, h('div', { class: 't1' }, h('b', { class: 'cut' }, where && r ? roomTitle(r) : name), h('span', { class: 'when' }, time(x.ts))),
      h('div', { class: 't2' }, h('span', { class: 'two' }, where && (r?.kind === 'group' || x.from === r?.me) && `${x.from === r.me ? '나' : name}: `, marked(text, words)))));
}

const lookHead = (close, ...kids) => h('div', { class: 'look-head' }, iconBtn('back', '닫기', close, { px: ChatHost.touch ? 24 : 18 }), kids);

/** `at`: the room {conn, id, el, goTo(id)}. */
function openSearch(at) {
  let run = 0;
  let timer = 0;
  let hits = [];
  let more = false;
  let partial = false;
  const list = h('div', { class: 'look-body' });
  const input = h('input', { type: 'search', placeholder: '대화 내용, 파일 이름', 'aria-label': '대화 검색', autocapitalize: 'off', spellcheck: false, oninput: () => { clearTimeout(timer); timer = setTimeout(find, 180); } });
  const el = h('div', { class: 'look' });
  put(el, lookHead(() => close(), h('div', { class: 'find' }, ic('search', 15), input)), list);
  const close = ChatHost.panel(el, at);
  async function find(next) {
    const q = input.value.trim();
    const mine = ++run;
    if (!q) { hits = []; more = false; return draw(); }
    const got = await findMessages(q, { conn: at.conn, room: at.id, before: next === true ? hits[hits.length - 1].ts : undefined });
    if (mine !== run) return;
    hits = next === true ? [...hits, ...got] : got;
    more = got.length === 60;
    draw();
  }
  function draw() {
    const words = searchWords(input.value);
    put(list, hits.map((x) => hitRow(x, words, false, async () => { await close(); at.goTo(x.id); })),
      more && h('button', { type: 'button', class: 'link', onclick: () => find(true) }, '더 보기'),
      !hits.length && h('div', { class: 'none mu' }, words.length ? '찾는 메시지가 없습니다' : '이 채팅방의 대화에서 찾습니다'),
      partial && h('div', { class: 'none mu' }, '이전 대화를 이 기기로 내려받는 중입니다. 오래된 메시지는 아직 나오지 않을 수 있습니다.'));
  }
  draw();
  call('chat_media', { conn: at.conn, room: at.id, kind: 'link', before: 0 }).then((r) => { partial = !r.all; draw(); }, () => {});
  input.focus();
}

// ---------------------------------------------------------------- small pictures

let loadingTiles = 0;
const tileQueue = [];
function nextTile() {
  while (loadingTiles < 3 && tileQueue.length) {
    const f = tileQueue.shift();
    loadingTiles++;
    f().finally(() => { loadingTiles--; nextTile(); });
  }
}
/** A picture of a message as a tile, fetched when it comes into view. */
function pictureTile(at, m, i, seen) {
  const img = h('img', { class: 'wait', alt: m.files[i].name, draggable: false });
  const fail = () => img.replaceWith(h('span', { class: 'nopic' }, ic('image', 22)));
  img.onload = () => img.classList.remove('wait');
  img.onerror = fail;
  const k = `${m.id}/${i}`;
  seen(img, () => {
    if (pictures.has(k)) { img.src = pictures.get(k); return; }
    tileQueue.push(async () => {
      if (!img.isConnected) return;
      try { img.src = await call('chat_picture', { conn: at.conn, room: at.id, id: m.id, idx: i, thumb: true, tile: true }); } catch { fail(); }
    });
    nextTile();
  });
  return img;
}

const picturesOf = (m) => (m.files_expired ? [] : m.files.map((f, i) => [f, i]).filter(([f]) => isPicture(f)).map(([, i]) => i));

/** What was shared in a room: pictures, videos and links. */
function openMedia(at) {
  const KINDS = [['image', '이미지'], ['video', '비디오'], ['link', '링크']];
  let kind = 'image';
  let msgs = [];
  let more = false;
  let all = true;
  let run = 0;
  const watch = new Map();
  const list = h('div', { class: 'look-body' });
  const tabs = h('div', { class: 'seg', role: 'tablist' });
  const el = h('div', { class: 'look' });
  put(el, lookHead(() => close(), h('b', {}, '공유된 미디어')), h('div', { class: 'look-tabs' }, tabs), list);
  const io = new IntersectionObserver((es) => { for (const e of es) if (e.isIntersecting) { io.unobserve(e.target); watch.get(e.target)?.(); watch.delete(e.target); } }, { root: list, rootMargin: '300px' });
  const seen = (img, f) => { watch.set(img, f); io.observe(img); };
  const close = ChatHost.panel(el, at);
  const go = async (m) => { await close(); at.goTo(m.id); };

  async function load(next) {
    const mine = ++run;
    const r = await call('chat_media', { conn: at.conn, room: at.id, kind, before: next ? msgs[msgs.length - 1].seq : undefined });
    if (mine !== run) return;
    msgs = next ? [...msgs, ...r.msgs] : r.msgs;
    ({ more, all } = r);
    draw();
  }
  function tile(m) {
    const who = `${writer(at.room(), m)}, ${fullTime(m.ts)}`;
    if (kind === 'video') {
      return m.files.filter(isVideo).map((f) => h('button', { type: 'button', class: 'tile film', title: `${f.name}\n${who}`, 'aria-label': f.name, onclick: () => videoMenu(at, m, m.files.indexOf(f), go) },
        f.poster ? h('img', { src: f.poster, alt: '' }) : h('span', { class: 'nopic' }, h('span', { class: 'two' }, f.name)), h('i', { class: 'play' }, ic('play', 18))));
    }
    const is = picturesOf(m);
    if (!is.length) return null;
    // The whole gallery can be leafed through, from this one on.
    const open = () => { const items = msgs.flatMap((x) => picturesOf(x).map((i) => ({ m: x, i }))); lookAt(at, items, items.findIndex((x) => x.m === m), go); };
    if (is.length === 1) return h('button', { type: 'button', class: 'tile', title: who, 'aria-label': `${m.files[is[0]].name}, ${who}`, onclick: open }, pictureTile(at, m, is[0], seen));
    return h('button', { type: 'button', class: `tile four of${Math.min(4, is.length)}`, title: `사진 ${is.length}장\n${who}`, 'aria-label': `사진 ${is.length}장, ${who}`, onclick: open },
      is.slice(0, 4).map((i) => h('span', {}, pictureTile(at, m, i, seen))), is.length > 4 && h('i', { class: 'plus' }, `+${is.length - 3}`));
  }
  const linkRows = (m) => [...new Set(linkify(m.text).filter((x) => x.href0).map((x) => x.href0))].map((url) => {
    const p = m.preview?.url === url ? m.preview : null;
    const host = new URL(url).hostname.replace(/^www\./, '');
    return h('div', { class: 'row linkrow', role: 'button', tabindex: 0, title: url, onclick: () => openUrl(url), onkeydown: (e) => { if (e.key === 'Enter' && e.target === e.currentTarget) openUrl(url); } },
      p?.image ? h('img', { class: 'thumb', src: p.image, alt: '' }) : h('span', { class: 'thumb' }, ic('link', 18)),
      h('div', { class: 'main' }, h('div', { class: 't1' }, h('b', { class: 'cut' }, p?.title || url)), h('div', { class: 't2' }, h('span', { class: 'cut' }, `${p?.site || host} · ${writer(at.room(), m)} · ${time(m.ts)}`))),
      iconBtn('chat', '대화에서 보기', (e) => { e.stopPropagation(); go(m); }, { px: 16 }));
  });
  function draw() {
    put(tabs, KINDS.map(([k, t]) => h('button', { type: 'button', role: 'tab', 'aria-selected': String(k === kind), class: k === kind ? 'on' : '', onclick: () => { if (k !== kind) { kind = k; msgs = []; more = false; list.scrollTop = 0; load(); } } }, t)));
    const months = [];
    for (const m of msgs) {
      const d = new Date(m.ts);
      const name = `${d.getFullYear()}년 ${d.getMonth() + 1}월`;
      if (months[months.length - 1]?.name !== name) months.push({ name, of: [] });
      months[months.length - 1].of.push(m);
    }
    const top = list.scrollTop;
    put(list, months.map(({ name, of }) => [h('div', { class: 'sec' }, name), kind === 'link' ? of.map(linkRows) : h('div', { class: 'tiles' }, of.map(tile))]),
      more && h('button', { type: 'button', class: 'link', onclick: () => load(true) }, '더 보기'),
      !msgs.length && h('div', { class: 'blank' }, ic({ image: 'image', video: 'film', link: 'link' }[kind], 36), h('b', {}, { image: '공유된 이미지가 없습니다', video: '공유된 비디오가 없습니다', link: '공유된 링크가 없습니다' }[kind])),
      !all && h('div', { class: 'none mu' }, '이전 대화를 이 기기로 내려받는 중입니다. 잠시 뒤 더 나타납니다.'));
    list.scrollTop = top;
  }
  draw();
  load().catch((e) => ChatHost.toast(errText(e)));
}

const openUrl = (url) => invoke('open_url', { url }).catch((e) => ChatHost.toast(errText(e)));

/** What can be done with a video. `go`: shows the message. */
function videoMenu(at, m, i, go) {
  const act = async (action) => {
    if (action !== 'save') ChatHost.toast('동영상을 준비하는 중입니다…');
    try { const r = await call('chat_file', { conn: at.conn, room: at.id, id: m.id, idx: i, action }); if (action === 'save') ChatHost.toast(r ? `저장했습니다: ${base(r)}` : '저장했습니다'); } catch (e) { ChatHost.toast(errText(e)); }
  };
  const items = [['play', '재생', () => act('open')], ChatHost.touch && ['share', '공유', () => act('share')], ['save', '저장', () => act('save')], go && ['chat', '대화에서 보기', () => go(m)]].filter(Boolean);
  const close = ChatHost.dialog(m.files[i].name, h('div', { class: 'menu' }, items.map(([ico, t, f]) => h('button', { type: 'button', onclick: async () => { await close(); f(); } }, ic(ico, 18), t))), {});
}

async function savePictures(at, m, idxs) {
  ChatHost.toast(`사진 ${idxs.length}장을 저장하는 중입니다…`);
  try {
    const to = await call('chat_save_all', { conn: at.conn, room: at.id, id: m.id, idxs });
    ChatHost.toast(`사진 ${idxs.length}장을 저장했습니다${to ? `: ${to}` : ''}`);
  } catch (e) { ChatHost.toast(errText(e)); }
}

/** Pictures at full size, one at a time. `items`: [{m, i}]; `go`: shows the message. */
function lookAt(at, items, n, go) {
  const img = h('img', { class: 'full', draggable: false });
  const name = h('span', { class: 'cut' });
  const many = h('button', { type: 'button', class: 'link' });
  const where = go && h('button', { type: 'button', class: 'link', onclick: async () => { const { m } = items[n]; await close(); go(m); } }, '대화에서 보기');
  const arrow = (dir, icon, label) => iconBtn(icon, label, () => step(dir), { class: `turn ${icon}`, px: 22 });
  const prev = arrow(-1, 'back', '이전 사진');
  const next = arrow(1, 'right', '다음 사진');
  const body = h('div', { class: 'viewer' }, h('div', { class: 'pane0' }, img, prev, next), h('div', { class: 'under0' }, name, where, many));
  function show() {
    const { m, i } = items[n];
    const mine = img.dataset.k = `${m.id}/${i}`;
    img.alt = m.files[i].name;
    put(name, items.length > 1 && h('b', { class: 'num' }, `${n + 1}/${items.length} `), m.files[i].name);
    const all = picturesOf(m);
    many.hidden = all.length < 2;
    put(many, `묶음 ${all.length}장 모두 저장`);
    many.onclick = () => savePictures(at, m, all);
    prev.hidden = n === 0;
    next.hidden = n === items.length - 1;
    // The small copy until the picture itself is there.
    if (pictures.has(mine)) img.src = pictures.get(mine); else img.removeAttribute('src');
    call('chat_picture', { conn: at.conn, room: at.id, id: m.id, idx: i }).then((u) => { if (img.dataset.k === mine) img.src = u; }, (e) => { if (img.dataset.k === mine && !img.src) ChatHost.toast(errText(e)); });
  }
  const step = (d) => { if (items[n + d]) { n += d; show(); } };
  const keys = (e) => { if (e.key === 'ArrowLeft') step(-1); else if (e.key === 'ArrowRight') step(1); };
  document.addEventListener('keydown', keys);
  let x0 = null;
  body.addEventListener('touchstart', (e) => { x0 = e.touches.length === 1 ? e.touches[0].clientX : null; }, { passive: true });
  body.addEventListener('touchend', (e) => { const d = x0 == null ? 0 : e.changedTouches[0].clientX - x0; x0 = null; if (Math.abs(d) > 50) step(d < 0 ? 1 : -1); }, { passive: true });
  const close = ChatHost.dialog('사진', body, { ok: '저장', wide: true, onclose: () => document.removeEventListener('keydown', keys), onok: async () => {
    const { m, i } = items[n];
    try { await call('chat_file', { conn: at.conn, room: at.id, id: m.id, idx: i, action: 'save' }); ChatHost.toast('저장했습니다'); } catch (e) { ChatHost.toast(errText(e)); }
    return items.length < 2;
  } });
  show();
}

/** A still of a video as a small JPEG, or null if this web view cannot play it. */
async function videoStill(src) {
  const v = h('video', { muted: true, playsInline: true, preload: 'auto', crossOrigin: 'anonymous' });
  const wait = (ev, ms) => new Promise((ok, no) => { v.addEventListener(ev, ok, { once: true }); v.addEventListener('error', no, { once: true }); setTimeout(no, ms); });
  try {
    const ready = wait('loadeddata', 8000);
    v.src = src;
    v.load();
    await ready;
    const there = wait('seeked', 4000);
    v.currentTime = Math.min(1, (v.duration || 0) / 4);
    await there;
    for (const [side, q] of [[480, 0.7], [360, 0.6], [240, 0.5]]) {
      const k = Math.min(1, side / Math.max(v.videoWidth, v.videoHeight));
      const c = h('canvas', { width: Math.round(v.videoWidth * k), height: Math.round(v.videoHeight * k) });
      c.getContext('2d').drawImage(v, 0, 0, c.width, c.height);
      const u = c.toDataURL('image/jpeg', q);
      if (u.startsWith('data:image/jpeg') && u.length < 48000) return u;
    }
  } catch { /* goes without one */ } finally { v.removeAttribute('src'); v.load(); }
  return null;
}
