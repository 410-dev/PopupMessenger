'use strict';
// The desktop windows. Every window loads this page; V says what it shows: the main
// window (people, chats, notes, groups), one chat room, or a small one (a note, writing,
// picking recipients, receiving, settings, connecting to a relay, a corner notification).
const win = T.window.getCurrentWindow();
let V = {}; // set by boot()
const $app = document.getElementById('app');
const render = (...els) => put($app, els);

const handle = (p) => p.username && h('span', { class: 'mu cut', title: '릴레이 사용자 이름' }, `@${p.username}`);
const VIA = { lan: 'LAN', relay: '릴레이', stored: '릴레이 보관' };
const viaTag = (v) => v && h('span', { class: `tag via-${v}`, title: v === 'stored' ? '릴레이 서버에 보관했다가 접속하면 전달' : '' }, VIA[v] || v);
// Messages from before 0.1.8 have no route: those from the relay say so in from_ip.
const viaOf = (m) => m.via || (m.from_ip === '릴레이' ? 'relay' : 'lan');
const MAC = navigator.userAgent.includes('Mac');
const SEND_KEY = MAC ? '⌘+Enter' : 'Ctrl+Enter';
const isSendKey = (e) => e.key === 'Enter' && (e.ctrlKey || e.metaKey);
const close = () => win.close();
const on = (events, f) => events.split(' ').forEach((e) => listen(e, (x) => f(x.payload)));
const findBox = (placeholder, oninput) => {
  const i = h('input', { type: 'search', placeholder, 'aria-label': placeholder, spellcheck: false, oninput });
  return { input: i, el: h('div', { class: 'find' }, ic('search', 15), i) };
};

document.addEventListener('contextmenu', (e) => { if (!e.target.closest('input,textarea,.body,.bubble')) e.preventDefault(); });
// Escape closes what is on top: a dialog, then a small window (never the main or a chat one).
let onEscape = null;
document.addEventListener('keydown', (e) => {
  if (e.key !== 'Escape' || composing(e)) return;
  if (layers.length) return layers[layers.length - 1]();
  if (!['main', 'room'].includes(V.v)) (onEscape || close)();
});

let toastTimer = 0;
function toast(text) {
  const t = document.getElementById('toast');
  t.textContent = text;
  t.classList.add('on');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => t.classList.remove('on'), 3200);
}

// ---------------------------------------------------------------- dialogs & menus
const layers = []; // close functions, the top one last

/** A dialog in this window. `onok` returning false keeps it open. Returns close(). */
function dialog(title, body, { ok, danger, onok, onclose, wide } = {}) {
  const before = document.activeElement;
  const shut = async () => {
    const i = layers.indexOf(shut);
    if (i < 0) return;
    layers.splice(i, 1);
    if (still.matches) scrim.remove();
    else { scrim.classList.add('out'); setTimeout(() => scrim.remove(), 150); }
    onclose?.();
    if (before?.isConnected) before.focus();
  };
  const go = async () => { if ((await onok?.()) !== false) shut(); };
  const okBtn = ok && h('button', { type: 'button', class: `primary${danger ? ' danger' : ''}`, onclick: go }, ok);
  const box = h('div', { class: `dialog${wide ? ' wide' : ''}`, role: 'dialog', 'aria-modal': 'true', 'aria-label': title },
    h('header', {}, h('b', { class: 'cut' }, title), iconBtn('x', '닫기', shut)), h('section', {}, body),
    ok && h('footer', {}, h('button', { type: 'button', onclick: shut }, '취소'), okBtn));
  const scrim = h('div', { class: 'scrim', onmousedown: (e) => { if (e.target === scrim) shut(); } }, box);
  box.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && okBtn && !composing(e) && e.target.matches('input:not([type=checkbox])')) go();
    if (e.key !== 'Tab') return;
    const f = [...box.querySelectorAll('button, input, select, textarea, a[tabindex], [tabindex="0"]')].filter((x) => !x.disabled && x.offsetParent);
    const edge = e.shiftKey ? f[0] : f[f.length - 1];
    if (document.activeElement === edge) { e.preventDefault(); (e.shiftKey ? f[f.length - 1] : f[0]).focus(); }
  });
  document.body.append(scrim);
  layers.push(shut);
  (box.querySelector('section input, section textarea') || okBtn || box.querySelector('button')).focus();
  return shut;
}
const ask = (title, text, ok, danger = true) => new Promise((resolve) => {
  let yes = false;
  dialog(title, h('p', {}, text), { ok, danger, onok: () => { yes = true; }, onclose: () => resolve(yes) });
});

/** A menu at a point or below an element. Items: [icon, label, action, class] or null for a line. */
function popMenu(at, items) {
  const shut = () => { const i = layers.indexOf(shut); if (i >= 0) layers.splice(i, 1); m.remove(); document.removeEventListener('mousedown', away, true); };
  const away = (e) => { if (!m.contains(e.target)) shut(); };
  const m = h('div', { class: 'float', role: 'menu' }, h('div', { class: 'menu' }, items.filter((x) => x || x === null).map((x) => (x
    ? h('button', { type: 'button', role: 'menuitem', class: x[3] || '', onclick: () => { shut(); x[2](); } }, typeof x[0] === 'string' ? ic(x[0], 16) : x[0], x[1]) : h('hr')))));
  document.body.append(m);
  const r = at instanceof Element ? at.getBoundingClientRect() : { left: at.clientX, right: at.clientX, bottom: at.clientY, top: at.clientY };
  const w = m.offsetWidth, t = m.offsetHeight;
  m.style.left = `${Math.max(6, Math.min(at instanceof Element ? r.right - w : r.left, innerWidth - w - 6))}px`;
  m.style.top = `${Math.max(6, r.bottom + 4 + t > innerHeight ? r.top - t - 4 : r.bottom + 4)}px`;
  layers.push(shut);
  document.addEventListener('mousedown', away, true);
  m.querySelector('button').focus();
}

// ---------------------------------------------------------------- file drops
// macOS and Linux: Tauri's native handler delivers paths (onDragDropEvent).
// Windows: WebView2 receives the drop itself and the files are forwarded to the
// app, which answers with their paths via window.__pmDrop (see src-tauri/src/windrop.rs).
// Views that accept files set onDrop; everywhere else drops are refused, which also
// keeps WebView2 from navigating to a dropped file.
let onDrop = null;
const hasFiles = (e) => e.dataTransfer && [...e.dataTransfer.types].includes('Files');
const highlight = (yes) => $app.classList.toggle('drop', yes && !!onDrop);
document.addEventListener('dragover', (e) => {
  if (!hasFiles(e)) return;
  e.preventDefault();
  e.dataTransfer.dropEffect = onDrop ? 'copy' : 'none';
  highlight(true);
});
document.addEventListener('dragleave', (e) => { if (!e.relatedTarget) highlight(false); });
document.addEventListener('drop', (e) => {
  if (!hasFiles(e)) return;
  e.preventDefault();
  highlight(false);
  if (onDrop && e.dataTransfer.files.length && window.chrome?.webview) {
    window.chrome.webview.postMessageWithAdditionalObjects('pm-drop', e.dataTransfer.files);
  }
});
window.__pmDrop = (paths) => { if (onDrop && paths.length) onDrop(paths); };
T.webview.getCurrentWebview().onDragDropEvent(({ payload: p }) => {
  highlight(p.type === 'enter' || p.type === 'over');
  if (p.type === 'drop' && onDrop) onDrop(p.paths);
});

/** Pasted files have no path: they are written to one. */
async function keepPasted(files) {
  const CH = 3 * 1024 * 1024;
  const out = [];
  for (const f of files) {
    const ref = await invoke('paste_open', { name: f.name });
    for (let at = 0; at < f.size; at += CH) await invoke('paste_write', { ref, data: await blobB64(f.slice(at, at + CH)) });
    out.push(ref);
  }
  return out;
}
const asFiles = async (paths) => (paths.length ? (await invoke('stat_paths', { paths })).filter((s) => s.ok).map((s) => ({ ref: s.path, name: base(s.path) + (s.dir ? '.zip' : ''), size: s.dir ? null : s.size })) : []);

// ---------------------------------------------------------------- people
const D = { peers: [], people: [], users: [], mine: [], many: false, contacts: new Map(), settings: {} };

/** Runs `f` once for many calls close together: with hundreds of people on a relay,
    something changes all the time. */
function calm(f, gap = 250) {
  let running = false;
  let again = false;
  return async () => {
    if (running) { again = true; return; }
    running = true;
    do {
      again = false;
      try { await f(); } catch (e) { console.warn(e); }
      await new Promise((r) => setTimeout(r, gap));
    } while (again);
    running = false;
  };
}
const nearness = (u) => { const s = u.devices.map((d) => d.state); return s.includes('both') || s.includes('lan') || u.devices.some((d) => d.lan); };
/** Order of the list of people (settings > appearance). */
const ORDER = {
  lan: (u) => (nearness(u) ? 0 : u.state === 'off' ? 3 : u.state === 'hold' ? 2 : 1),
  relay: (u) => (u.account && !['off', 'hold'].includes(u.state) ? 0 : nearness(u) ? 1 : u.state === 'hold' ? 2 : 3),
};
function listedUsers() {
  const how = D.settings.people_order || 'lan';
  const list = how === 'hide_lan' ? D.users.filter((u) => u.account) : how === 'hide_relay' ? D.users.filter((u) => !u.account || nearness(u)) : D.users;
  const rank = ORDER[how === 'relay' || how === 'hide_lan' ? 'relay' : 'lan'];
  return list.map((u) => [rank(u), u]).sort((a, b) => a[0] - b[0]).map((x) => x[1]); // stable: by name within
}

/** Loads devices and accounts and puts them together: a user is an account with its
    devices, or a device on the LAN that belongs to no account here. */
async function loadPeople() {
  [D.peers, D.people, D.settings] = await Promise.all([invoke('peers'), invoke('people'), invoke('get_settings')]);
  const byId = new Map(D.peers.map((p) => [p.id, p]));
  const own = new Set(D.people.filter((p) => p.me).flatMap((p) => p.devices));
  D.mine = D.peers.filter((p) => p.mine || own.has(p.id));
  const used = new Set(D.mine.map((p) => p.id));
  D.many = new Set(D.people.map((p) => p.conn)).size > 1;
  D.users = D.people.filter((p) => !p.me).map((p) => {
    const devices = p.devices.map((id) => byId.get(id)).filter(Boolean);
    devices.forEach((d) => used.add(d.id));
    return { ...p, key: `${p.conn}/${p.account}`, chat: { conn: p.conn, account: p.account }, devices, state: devices.length ? bestState(devices.map((d) => d.state)) : p.state };
  });
  for (const p of D.peers) if (!used.has(p.id)) D.users.push({ key: p.id, name: p.display, username: p.username, devices: [p], state: p.state, chat: { conn: LAN, account: p.id } });
  D.users.sort((a, b) => a.name.localeCompare(b.name, 'ko', { numeric: true }));
  D.contacts = new Map([[LAN, []]]);
  for (const p of D.people) if (p.me) (D.contacts.get(p.conn) || D.contacts.set(p.conn, []).get(p.conn)).push(p);
  for (const u of D.users) (D.contacts.get(u.chat.conn) || D.contacts.set(u.chat.conn, []).get(u.chat.conn)).push({ ...u, ...u.chat });
}
const reachable = (u) => u.devices.filter((d) => d.reach).map((d) => d.id);
const userOf = (dev) => D.users.find((u) => u.devices.some((d) => d.id === dev));
const deviceName = (d) => d.host || d.display;
const matches = (u, s) => !s || `${u.name} ${u.username || ''} ${u.devices.map((d) => `${d.display} ${d.host} ${d.ip}`).join(' ')}`.toLowerCase().includes(s.replace(/^@/, ''));

const writeTo = (ids) => (ids.length ? invoke('open_compose', { to: ids, files: [], reply: null }) : toast('지금은 이 사람에게 보낼 수 없습니다'));

// Relay address (docs/relay-protocol.md 9.1): <id>[:<device>]@[<departments>:]<tenancy>:<server>.
// Usernames may contain '@', so the part after the last one decides.
function isAddr(s) {
  const i = s.lastIndexOf('@');
  return i > 0 && !/\s/.test(s) && /^[^@]*:[^@:]/.test(s.slice(i + 1));
}
/** A typed address, checked by the relay that would send to it (and its policy). */
function addressRow(addr, then) {
  const sub = h('span', { class: 'cut' }, '다른 조직이나 부서의 주소 — 눌러서 확인');
  const row = h('div', { class: 'row', role: 'button', tabindex: 0, onclick: async () => {
    sub.textContent = '확인하는 중…';
    try {
      const r = await invoke('relay_resolve', { address: addr });
      then(addr, r.people.map((p) => p.name || p.username).filter(Boolean));
      sub.textContent = `${r.people.length}명 · ${r.label}`;
    } catch (e) { sub.textContent = errText(e); sub.className = 'er'; }
  } }, h('div', { class: 'avatar plain' }, '@'), h('div', { class: 'main' }, h('div', { class: 't1' }, h('b', { class: 'cut mono' }, addr)), h('div', { class: 't2' }, sub)));
  return row;
}

/**
 * Check people, their single devices, groups and departments. `sel` is a Set of device
 * ids (and addresses). `all`: people who cannot be reached now too (for editing groups).
 */
function recipients(sel, { all = false, onchange, onpick, exclude } = {}) {
  let groups = [];
  let depts = [];
  const open = new Set();
  const q = findBox('이름, 그룹, 부서 또는 주소', () => draw());
  const list = h('div', { class: 'list', style: 'padding:0' });
  const el = h('div', { class: 'pane', style: 'gap:8px' }, q.el, list);
  const tick = (ids, some) => {
    const cb = h('input', { type: 'checkbox', disabled: !ids.length, checked: ids.length > 0 && ids.every((x) => sel.has(x)), 'aria-label': some, onclick: (e) => e.stopPropagation(), onchange: () => {
      ids.forEach((x) => (cb.checked ? sel.add(x) : sel.delete(x)));
      onchange?.();
      draw();
    } });
    cb.indeterminate = !cb.checked && ids.some((x) => sel.has(x));
    return cb;
  };
  const row = (ids, face, name, sub, extra, cls = '') => {
    const cb = tick(ids, name);
    return h('label', { class: `row ${cls}${ids.length ? '' : ' dim'}` }, cb, face, h('div', { class: 'main' }, h('div', { class: 't1' }, name), sub && h('div', { class: 't2' }, h('span', { class: 'cut' }, sub))), extra);
  };
  function draw() {
    const raw = q.input.value.trim();
    const s = raw.toLowerCase();
    const can = (ids) => (all ? ids : ids.filter((x) => D.peers.find((p) => p.id === x)?.reach));
    const found = D.users.filter((u) => u.devices.length && matches(u, s) && (all || u.state !== 'off'));
    const users = found.slice(0, 100);
    const sets = [
      ...(exclude === 'groups' ? [] : groups).map((g) => ({ name: g.name, sub: `그룹 · ${g.members.length}대`, ids: can(g.members.map((m) => m.id)) })),
      ...depts.map((d) => ({ name: d.name, sub: `부서 · ${d.people}명${D.many ? ` · ${d.label}` : ''}`, ids: can(d.members) })),
    ].filter((x) => !s || x.name.toLowerCase().includes(s));
    const device = (d) => row(can([d.id]), dot(d.state), h('span', { class: 'cut' }, deviceName(d)), null, null, 'sub');
    const fold = (u) => u.devices.length > 1 && iconBtn('right', '기기별로 고르기', (e) => { e.preventDefault(); open.has(u.key) ? open.delete(u.key) : open.add(u.key); draw(); }, { class: `fold${open.has(u.key) ? ' open' : ''}` });
    const mine = D.mine.filter((d) => (all || d.reach) && matches({ name: d.display, devices: [d] }, s));
    const top = list.scrollTop;
    put(list,
      [...sel].filter(isAddr).map((a) => row([a], h('div', { class: 'avatar plain sm' }, '@'), h('b', { class: 'cut mono' }, a))),
      isAddr(raw) && !sel.has(raw) && addressRow(raw, (a) => { sel.add(a); onchange?.(); draw(); }),
      sets.length > 0 && [h('div', { class: 'sec' }, '그룹과 부서'), sets.map((x) => row(x.ids, h('div', { class: 'avatar plain' }, ic('group', 16)), h('b', { class: 'cut' }, x.name), x.sub))],
      users.length > 0 && [h('div', { class: 'sec' }, '사용자'), users.map((u) => [
        row(all ? u.devices.map((d) => d.id) : reachable(u), avatar(u.name, u.state), [h('b', { class: 'cut' }, u.name), handle(u), D.many && u.label && h('span', { class: 'tag' }, u.label)],
          STATE[u.state] + (u.devices.length > 1 ? ` · 기기 ${u.devices.length}대` : ''), fold(u)),
        open.has(u.key) && u.devices.map(device)]), found.length > 100 && h('div', { class: 'none mu' }, `${found.length - 100}명 더 있습니다. 이름으로 검색하세요`)],
      mine.length > 0 && [h('div', { class: 'sec' }, '내 기기'), mine.map((d) => row(can([d.id]), avatar(deviceName(d), d.state), h('b', { class: 'cut' }, deviceName(d)), STATE[d.state]))],
      !users.length && !sets.length && !mine.length && !isAddr(raw) && h('div', { class: 'none mu' }, raw ? '찾는 사람이 없습니다' : '보낼 수 있는 사람이 없습니다'));
    list.scrollTop = top;
  }
  q.input.addEventListener('keydown', (e) => { if (e.key === 'Enter' && !composing(e)) { e.stopPropagation(); if (sel.size && !q.input.value) onpick?.(); else list.querySelector('.row')?.click(); } });
  const load = calm(async () => {
    [groups, depts] = await Promise.all([invoke('groups'), invoke('departments'), loadPeople()]);
    if (el.isConnected || !list.children.length) draw();
  });
  on('peers groups relay', load);
  load();
  return { el, focus: () => q.input.focus() };
}
const chosen = (sel) => { // people, not devices
  const users = new Set([...sel].map((id) => userOf(id)?.key || id));
  return users.size;
};

// ---------------------------------------------------------------- main window
const TABS = [['people', 'users', '사용자'], ['chat', 'chat', '채팅'], ['notes', 'note', '쪽지'], ['groups', 'group', '그룹']];

async function main() {
  $app.className = '';
  await loadPeople();
  let tab = V.tab || D.settings.start_tab;
  if (!TABS.some((t) => t[0] === tab)) tab = 'people';
  const stage = h('main');
  const btns = {};
  const tabsEl = h('nav', { class: 'tabs', role: 'tablist' });
  const meBtn = h('button', { type: 'button', class: 'mine', title: '내 상태', onclick: (e) => statusMenu(e.currentTarget) });
  const views = { people: peopleTab(), chat: chatTab(), notes: notesTab(), groups: groupsTab() };
  const openTab = (t, focus) => {
    if (views[tab] && tab !== t) views[tab].hide?.();
    tab = t;
    drawTabs();
    put(stage, views[t].el);
    views[t].show?.(focus);
  };
  main.go = openTab;
  let unread = 0;
  function drawTabs() {
    put(tabsEl, TABS.map(([id, icon, label]) => (btns[id] = h('button', { type: 'button', role: 'tab', 'aria-selected': String(tab === id), class: tab === id ? 'on' : '', onclick: () => openTab(id) },
      ic(icon, 16), label, id === 'notes' ? count(unread) : id === 'chat' ? count(Chat.unread()) : null))));
  }
  async function drawMe() {
    const s = await invoke('get_settings');
    const st = { online: 'online', dnd: 'dnd', offline: 'off' }[s.status];
    put(meBtn, h('span', { class: `dot s-${st}` }), h('span', { class: 'cut' }, s.name));
  }
  function statusMenu(at) {
    const item = (id, label) => [h('span', { class: `dot s-${{ online: 'online', dnd: 'dnd', offline: 'off' }[id]}` }), label, () => invoke('set_status', { status: id })];
    popMenu(at, [item('online', '온라인'), item('dnd', '방해금지'), item('offline', '오프라인으로 표시')]);
  }
  main.badges = async () => {
    unread = (await invoke('inbox')).filter((m) => !m.read).length;
    drawTabs();
  };
  const gear = iconBtn('gear', '설정', () => invoke('open_settings'));
  const news = h('div', { class: 'news', hidden: true });
  // Installs itself when nobody is here; only what needs the user is said aloud.
  const drawNews = async () => {
    const u = await invoke('update_status');
    const ready = u.phase === 'ready' || u.phase === 'blocked';
    gear.classList.toggle('dot1', ready);
    gear.title = ready ? `설정 · 새 버전 ${u.version}` : '설정';
    news.hidden = !(ready && (u.manual || u.failed || u.phase === 'blocked')) || news.dataset.no === u.version;
    put(news, ic('update', 16), h('span', { class: 'grow1' }, u.phase === 'blocked' ? `새 버전 ${u.version}: 업데이트하면 연결할 수 없는 서버가 있습니다` : `새 버전 ${u.version} 버전을 설치할 수 있습니다`),
      h('button', { type: 'button', class: 'mini', onclick: () => (u.phase === 'blocked' ? invoke('open_settings') : invoke('update_install', { anyway: false }).catch((e) => toast(errText(e)))) }, u.phase === 'blocked' ? '보기' : '설치'),
      iconBtn('x', '나중에', () => { news.dataset.no = u.version; news.hidden = true; }, { px: 14 }));
  };
  render(h('header', { class: 'top' }, tabsEl, meBtn, gear), news, stage);
  on('update', calm(drawNews));
  drawNews();
  on('status relay peers', calm(drawMe));
  on('inbox', main.badges);
  on('goto', (v) => openTab(v.tab || tab, v.focus));
  document.addEventListener('keydown', (e) => {
    if ((e.ctrlKey || e.metaKey) && /^[1-4]$/.test(e.key)) { e.preventDefault(); openTab(TABS[e.key - 1][0]); }
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'f') { const i = stage.querySelector('input[type=search]'); if (i) { e.preventDefault(); i.focus(); i.select(); } }
  });
  await Promise.all([drawMe(), Chat.load(), main.badges()]);
  openTab(tab, V.focus);
}
/** Opens a chat in the main window, or from another window there. */
const showRoom = (conn, room) => (V.v === 'main' ? main.go('chat', { conn, room }) : invoke('open_main', { tab: 'chat', focus: { conn, room } }));

// ---------- people
function peopleTab() {
  const open = new Set();
  let selected = '';
  let allMine = false;
  let extra = 0; // people asked for beyond the limit
  let recent = [];
  const q = findBox('이름, @사용자 이름, 컴퓨터 이름 또는 주소', () => { clearTimeout(timer); timer = setTimeout(lookup, 300); extra = 0; draw(); });
  const list = h('div', { class: 'list' });
  const el = h('div', { class: 'pane' }, h('div', { class: 'tools wide' }, q.el, iconBtn('refresh', '다시 탐색', () => { invoke('rescan'); toast('사용자를 다시 찾는 중입니다'); })), list);
  let timer = 0;
  // On servers that list only people you know, the search asks the server too.
  async function lookup() { if (q.input.value.trim().length > 1) await invoke('search_contacts', { query: q.input.value }); }

  const canChat = (u) => u.chat && Chat.conn(u.chat.conn)?.chat;
  const chat = (u) => directChat(u.chat.conn, u.chat.account, showRoom);
  function act(u, ids) {
    if (D.settings.dblclick === 'chat' && canChat(u)) return chat(u);
    if (!ids.length && canChat(u)) return chat(u);
    writeTo(ids);
  }
  const pick = (key, row) => { selected = key; list.querySelectorAll('.row.on').forEach((x) => x.classList.remove('on')); row.classList.add('on'); };
  const menu = (e, u, ids, d) => popMenu(e, [
    ['pen', '쪽지 보내기', () => writeTo(ids)],
    canChat(u) && !(d && u.account && u.devices.length > 1) && ['chat', '채팅하기', () => chat(u)],
    d && d.state === 'off' && !d.account && null,
    d && d.state === 'off' && !d.account && ['trash', '목록에서 지우기', async () => {
      if (await ask('목록에서 지우기', `'${d.display}' 님을 목록과 모든 그룹에서 지웁니다. 다시 접속하면 다시 나타납니다.`, '지우기')) invoke('forget_peer', { id: d.id }).catch((x) => toast(errText(x)));
    }, 'danger'],
  ]);
  // Chats are with people: a single device of theirs only takes notes.
  function buttons(u, ids, chatty) {
    return h('div', { class: 'do' }, h('button', { type: 'button', class: 'icon', title: '쪽지 보내기', 'aria-label': `${u.name}에게 쪽지 보내기`, disabled: !ids.length, onclick: (e) => { e.stopPropagation(); writeTo(ids); } }, ic('pen', 15)),
      chatty && canChat(u) && h('button', { type: 'button', class: 'icon', title: '채팅하기', 'aria-label': `${u.name}과 채팅하기`, onclick: (e) => { e.stopPropagation(); chat(u); } }, ic('chat', 15)));
  }
  function line(key, u, { ids, face, name, sub, after, cls = '', device }) {
    const row = h('div', { class: `row ${cls}${selected === key ? ' on' : ''}${(device || u).state === 'off' ? ' dim' : ''}`, role: 'button', tabindex: 0,
      onclick: () => pick(key, row), ondblclick: () => (device && u.account ? writeTo(ids) : act(u, ids)), oncontextmenu: (e) => { pick(key, row); menu(e, u, ids, device || (u.devices.length === 1 && u.devices[0])); },
      onkeydown: (e) => { if (e.key === 'Enter' && e.target === row) act(u, ids); } },
    face, h('div', { class: 'main' }, h('div', { class: 't1' }, name), sub && h('div', { class: 't2' }, h('span', { class: 'cut' }, sub))), buttons(u, ids, !(device && u.account)), after);
    return row;
  }
  const deviceLine = (u, d, key) => line(key, u, { ids: d.reach ? [d.id] : [], device: d, cls: 'sub', face: dot(d.state),
    name: h('span', { class: 'cut' }, deviceName(d)), sub: [STATE[d.state], d.ip && d.ip !== '릴레이' && d.ip].filter(Boolean).join(' · ') });
  function userLine(u, sub, prefix = '') {
    const key = prefix + u.key;
    const unfolded = open.has(key);
    const fold = u.devices.length > 0 && !prefix && iconBtn('right', unfolded ? '기기 접기' : '기기별로 보기', (e) => { e.stopPropagation(); unfolded ? open.delete(key) : open.add(key); draw(); },
      { class: `fold${unfolded ? ' open' : ''}`, 'aria-expanded': String(unfolded), ondblclick: (e) => e.stopPropagation() });
    return [line(key, u, { ids: reachable(u), face: avatar(u.name, u.state), name: [h('b', { class: 'cut' }, u.name), handle(u), D.many && u.label && h('span', { class: 'tag' }, u.label)],
      sub: sub || STATE[u.state] + (u.devices.length > 1 ? ` · 기기 ${u.devices.length}대` : ''), after: fold }),
    unfolded && u.devices.map((d) => deviceLine(u, d, `${key}/${d.id}`))];
  }

  /** The last people (or devices) written to or heard from, by note or chat. */
  async function loadRecent() {
    const [inbox, sent] = await Promise.all([invoke('inbox'), invoke('sent_list')]);
    const seen = [
      ...inbox.map((m) => ({ id: m.from_id, ts: m.ts, what: '받은 쪽지' })),
      ...sent.flatMap((s) => s.to.filter((r) => r.ok).map((r) => ({ id: r.id, ts: s.ts, what: '보낸 쪽지' }))),
      ...Chat.rooms.filter((r) => r.kind === 'direct' && others(r).length === 1 && r.last).map((r) => ({ user: r.conn === LAN ? r.id : `${r.conn}/${others(r)[0].account}`, ts: r.ts, what: '채팅' })),
    ].sort((a, b) => b.ts - a.ts);
    const out = new Map();
    for (const x of seen) {
      const own = x.id && D.mine.find((d) => d.id === x.id);
      const u = x.user ? D.users.find((v) => v.key === x.user) : own ? { key: own.id, name: deviceName(own), devices: [own], state: own.state } : userOf(x.id);
      if (!u || out.has(u.key)) continue;
      const d = x.id && u.account && u.devices.length > 1 && u.devices.find((v) => v.id === x.id);
      out.set(u.key, { u, sub: [x.what, time(x.ts), d && deviceName(d)].filter(Boolean).join(' · ') });
      if (out.size >= D.settings.recent_max) break;
    }
    recent = [...out.values()];
  }

  function draw() {
    const raw = q.input.value.trim();
    const s = raw.toLowerCase();
    const all = (s ? D.users : listedUsers()).filter((u) => matches(u, s));
    const users = all.slice(0, D.settings.people_max + extra);
    const mine = D.mine.filter((d) => matches({ name: d.display, devices: [d] }, s));
    const shown = allMine || s ? mine : mine.slice(0, 3);
    const top = list.scrollTop;
    const linked = Chat.status.length > 0;
    const on = all.filter((u) => !['off', 'hold'].includes(u.state)).length;
    put(list, h('div', { class: 'wide' },
      isAddr(raw) && addressRow(raw, (a) => writeTo([a])),
      mine.length > 0 && (D.settings.show_mine || s) && [h('div', { class: 'sec' }, '내 기기'), shown.map((d) => line(`mine/${d.id}`, { name: deviceName(d), devices: [d], state: d.state }, { ids: d.reach ? [d.id] : [], device: d, face: avatar(deviceName(d), d.state), name: h('b', { class: 'cut' }, deviceName(d)), sub: STATE[d.state] })),
        mine.length > 3 && !s && h('button', { type: 'button', class: 'link moreline', 'aria-expanded': String(allMine), onclick: () => { allMine = !allMine; draw(); } }, allMine ? '접기' : `${mine.length - 3}대 더 보기`)],
      !s && D.settings.show_recent && recent.length > 0 && [h('div', { class: 'sec' }, '최근 연락'), recent.map(({ u, sub }) => userLine(u, sub, 'recent/'))],
      users.length > 0 && [h('div', { class: 'sec' }, s ? '검색 결과' : '사용자', h('span', { class: 'num', style: 'font-weight:400' }, s ? all.length : `${on}명 접속 중 · 전체 ${all.length}명`)), users.map((u) => userLine(u)),
        all.length > users.length && h('button', { type: 'button', class: 'link moreline', onclick: () => { extra += D.settings.people_max; draw(); } }, `${all.length - users.length}명 더 있습니다 · 더 보기`)]),
    !users.length && !isAddr(raw) && (s ? mine.length ? '' : blank('search', '찾는 사람이 없습니다', linked ? '다른 조직의 사람은 주소(예: kim@example:relay.example.com)로 찾을 수 있습니다.' : '릴레이 서버에 연결하면 다른 네트워크의 사용자도 찾을 수 있습니다.')
      : blank('users', '아직 보이는 사용자가 없습니다', '같은 네트워크에서 PopupMessenger를 켜 둔 사람이 여기에 나타납니다.', !linked && h('button', { type: 'button', class: 'primary', onclick: () => invoke('open_relay_setup') }, '릴레이 서버 연결'))));
    list.scrollTop = top;
  }
  const reload = calm(async () => { await loadPeople(); await loadRecent(); if (el.isConnected) draw(); });
  on('peers relay inbox sent', reload);
  q.input.addEventListener('keydown', (e) => { if (e.key === 'Enter' && !composing(e)) lookup(); if (e.key === 'Escape' && q.input.value) { q.input.value = ''; draw(); } });
  return { el, show: async (focus) => { draw(); reload(); if (focus === 'search') q.input.focus(); } };
}

// ---------- chats
function chatTab() {
  let room = null; // the open chatRoom()
  let hits = []; // messages found in all rooms
  let finding = 0;
  const q = findBox('채팅방, 메시지 검색', () => { draw(); clearTimeout(finding); finding = setTimeout(find, 200); });
  async function find() {
    const s = q.input.value.trim();
    const got = s ? await findMessages(s).catch(() => []) : [];
    if (s === q.input.value.trim()) { hits = got; draw(); }
  }
  const list = h('div', { class: 'list' });
  const stage = h('div', { class: 'stage' });
  const el = h('div', { class: 'split' }, h('div', { class: 'side' }, h('div', { class: 'tools' }, q.el, iconBtn('plus', '새 채팅', () => newChat(open))), list), stage);
  const shutRoom = () => { room?.close(); room = null; onDrop = null; el.classList.remove('open'); idle(); draw(); };
  const pop = (r) => { invoke('open_room', { conn: r.conn, room: r.id }); if (room?.id === r.id) shutRoom(); };
  function open(conn, id) {
    if (room?.conn === conn && room.id === id) return room.focus();
    room?.close();
    room = chatRoom(conn, id, { left: iconBtn('back', '목록으로', shutRoom, { class: 'back' }), right: iconBtn('pop', '새 창으로 열기', () => pop({ conn, id })) });
    // Just opened from the list of people after having been deleted: stays until used.
    room.fresh = !!Chat.room(conn, id)?.hidden;
    put(stage, room.el);
    el.classList.add('open');
    onDrop = async (paths) => room?.addFiles(await asFiles(paths));
    draw();
    room.focus();
  }
  function idle() {
    const usable = Chat.usable().length;
    put(stage, Chat.listed().length ? blank('chat', '채팅방을 고르세요', '두 번 누르면 따로 창으로 열려 여러 대화를 나란히 볼 수 있습니다.')
      : usable || ChatHost.contacts(LAN).length ? blank('chat', '대화를 시작해 보세요', usable ? '채팅은 서버에 저장되어 내 모든 기기에서 이어집니다.' : '같은 네트워크의 사람과 바로 채팅할 수 있습니다. 대화는 이 컴퓨터에 저장됩니다.', h('button', { type: 'button', class: 'primary', onclick: () => newChat(open) }, '새 채팅'))
        : Chat.status.length ? blank('server', Chat.status.some((c) => c.online) ? '이 서버에서는 채팅을 쓸 수 없습니다' : '서버에 연결하는 중입니다', Chat.status.some((c) => c.online) && '관리자가 채팅을 꺼 두었거나, 서버를 업데이트해야 합니다.')
          : blank('server', '아직 채팅할 사람이 없습니다', '릴레이 서버에 연결하거나, 같은 네트워크에서 상대가 PopupMessenger를 켜면 채팅할 수 있습니다.', h('button', { type: 'button', class: 'primary', onclick: () => invoke('open_relay_setup') }, '릴레이 서버 연결')));
  }
  function draw() {
    const s = q.input.value.trim().toLowerCase();
    const shown = Chat.listed().filter((r) => !s || `${roomTitle(r)} ${r.members.map((m) => `${m.name} ${m.username}`).join(' ')}`.toLowerCase().includes(s));
    const top = list.scrollTop;
    put(list, shown.length ? shown.map((r) => roomRow(r, { on: room?.id === r.id && room.conn === r.conn, onclick: () => open(r.conn, r.id), ondblclick: () => pop(r), onmenu: (e) => popMenu(e, roomMenu(r, { pop: () => pop(r) })) }))
      : !(s && hits.length) && h('div', { class: 'none mu' }, s ? '찾는 채팅방이나 메시지가 없습니다' : '채팅방이 없습니다'),
    s && hits.length > 0 && [h('div', { class: 'sec' }, '메시지'), hits.map((x) => hitRow(x, searchWords(s), true, () => { open(x.conn, x.room); room.goTo(x.id); }))]);
    list.scrollTop = top;
  }
  let busy = false;
  let again = false;
  // Many changes at once (a sync) are drawn once.
  async function reload() {
    if (busy) { again = true; return; }
    busy = true;
    do {
      again = false;
      await Chat.load();
      // Left, or deleted while open.
      const now = room && Chat.room(room.conn, room.id);
      if (room && Chat.status.length + (room.conn === LAN) && (!now || (now.hidden && !room.fresh))) shutRoom();
      else if (now && !now.hidden) room.fresh = false;
      await room?.refresh();
      if (el.isConnected) { draw(); if (!room) idle(); }
      main.badges?.();
    } while (again);
    busy = false;
  }
  on('chat relay peers', reload);
  idle();
  return { el, hide: () => { ChatHost.viewing('', ''); onDrop = null; }, show: (focus) => {
    draw();
    if (focus?.room) open(focus.conn, focus.room);
    else if (room) { onDrop = async (paths) => room?.addFiles(await asFiles(paths)); room.latest(); room.refresh(); room.focus(); } else idle();
  } };
}

async function roomView() {
  $app.className = '';
  await Promise.all([Chat.load(), loadPeople()]);
  const r = Chat.room(V.conn, V.room);
  if (!r) return close();
  const room = chatRoom(V.conn, V.room);
  const name = () => { const x = Chat.room(V.conn, V.room); if (x) win.setTitle(roomTitle(x)); return x; };
  name();
  onDrop = async (paths) => room.addFiles(await asFiles(paths));
  render(room.el);
  room.focus();
  on('chat relay peers', calm(async () => { await loadPeople(); await Chat.load(); if (!name() && (V.conn === LAN || Chat.status.length)) return close(); await room.refresh(); }, 60));
}

// ---------- notes
function noteView(m, { popup, done }) {
  const viewer = noteView.me;
  const others = m.group ? m.group.members.filter((x) => x.id !== viewer) : [];
  const reply = (to) => { invoke('open_compose', { to, files: [], reply: m.id }); if (popup) close(); };
  return h('div', { class: 'note' },
    h('div', { class: 'note-head' }, avatar(m.from_name), h('div', { class: 'who' }, h('b', { class: 'cut' }, m.from_name),
      h('div', { class: 'line2' }, viaTag(viaOf(m)), h('span', {}, `${m.from_ip && m.from_ip !== '릴레이' ? `${m.from_ip} · ` : ''}${fullTime(m.ts)}`))),
    !popup && iconBtn('trash', '지우기', async () => { if (await ask('쪽지 지우기', '받은 쪽지를 지웁니다. 받은 파일은 그대로 남습니다.', '지우기')) { invoke('delete_message', { id: m.id }); done(); } })),
    // From another tenancy: not a contact, so the address says who it is (and replies go there).
    m.from_id === m.from_address && h('div', { class: 'mu mono sel', title: '답장은 이 주소로 갑니다' }, m.from_address),
    m.group && h('details', { class: 'group' }, h('summary', {}, h('b', {}, m.group.name || '그룹'), h('span', { class: 'mu' }, ` · 함께 받은 사람 ${others.length}명`)),
      h('div', {}, others.length ? others.map((x) => x.name || x.id).join(', ') : '없음')),
    h('div', { class: 'body' }, linkify(m.text)),
    m.note && h('div', { class: 'warn' }, m.note),
    fileList(m.files, true),
    h('div', { class: 'bar' }, others.length > 0 && h('button', { type: 'button', onclick: () => reply([m.from_id, ...others.map((x) => x.id)]) }, '전체 답장'),
      h('button', { type: 'button', class: 'primary', onclick: () => reply([m.from_id]) }, '답장')));
}
function fileList(files, received) {
  const run = (f, reveal) => invoke('open_path', { path: f.path, reveal }).catch((e) => toast(errText(e)));
  return files.length > 0 && h('div', { class: 'files' }, files.map((f) => h('div', { class: 'file' }, ic('file', 16),
    h('a', { class: 'cut', title: f.path, role: 'link', tabindex: 0, onclick: () => run(f, false) }, f.name), h('span', { class: 'mu num' }, size(f.size)), received && iconBtn('folder', '폴더에서 보기', () => run(f, true), { px: 15 }))));
}
const names = (s) => [...new Set(s.to.map((r) => r.name))].join(', ');
function sentView(s, { done, popup }) {
  const bad = s.to.filter((r) => !r.ok);
  return h('div', { class: 'note' },
    h('div', { class: 'note-head' }, avatar(s.group || names(s)), h('div', { class: 'who' }, h('b', { class: 'cut' }, s.group || names(s)), h('div', { class: 'line2' }, `${s.group ? `${names(s)} · ` : ''}${fullTime(s.ts)}`)),
      !popup && iconBtn('trash', '지우기', async () => { if (await ask('보낸 쪽지 지우기', '보낸 기록만 지웁니다. 받은 사람의 쪽지는 그대로입니다.', '지우기')) { invoke('delete_sent', { id: s.id }); done(); } })),
    h('div', { class: 'body' }, linkify(s.text)),
    fileList(s.files, false),
    h('div', { class: 'routes' }, s.to.filter((r) => r.ok).map((r) => h('div', {}, viaTag(r.via || 'lan'), ` ${r.name}`, r.via === 'stored' && h('span', { class: 'mu' }, ' — 접속하면 전달')))),
    bad.length > 0 && h('div', { class: 'err' }, bad.map((r) => `${r.name}: ${r.error}`).join('\n')),
    h('div', { class: 'bar' }, h('button', { type: 'button', onclick: () => invoke('open_compose', { to: (bad.length ? bad : s.to).map((r) => r.id), files: s.files.map((f) => f.path), reply: null, text: s.text }) }, '다시 보내기')));
}

function notesTab() {
  let box = 'in';
  let opened = '';
  const q = findBox('사람, 내용, 파일 이름 검색', () => draw());
  const readAll = iconBtn('check', '모두 읽음으로 표시', () => invoke('mark_all_read'));
  const seg = h('div', { class: 'seg', style: 'margin:0 12px 4px', role: 'tablist' });
  const list = h('div', { class: 'list fabbed' });
  const stage = h('div', { class: 'stage' });
  const el = h('div', { class: 'split' }, h('div', { class: 'side' }, h('div', { class: 'tools' }, q.el, readAll), seg, list), stage,
    h('button', { type: 'button', class: 'fab', title: '새 쪽지', 'aria-label': '새 쪽지', onclick: () => invoke('open_compose', { to: [], files: [], reply: null }) }, ic('pen', 21)));
  const hit = (...parts) => { const s = q.input.value.trim().toLowerCase(); return !s || parts.flat().join('\n').toLowerCase().includes(s); };
  const shut = () => { opened = ''; el.classList.remove('open'); put(stage, blank('note', '쪽지를 고르세요', '받은 쪽지를 누르면 여기에 내용이 보입니다.')); draw(); };
  async function open(id) {
    opened = id;
    const v = box === 'in' ? await invoke('get_message', { id }) : await invoke('get_sent', { id });
    if (!v) return shut();
    const view = (box === 'in' ? noteView : sentView)(v, { done: shut });
    view.querySelector('.note-head').prepend(iconBtn('back', '목록으로', shut, { class: 'back' }));
    put(stage, view);
    el.classList.add('open');
    draw();
  }
  const row = (id, unread, name, when, text, tag) => h('div', { class: `row${unread ? ' unread' : ''}${opened === id ? ' on' : ''}`, role: 'button', tabindex: 0, onclick: () => open(id),
    ondblclick: () => invoke(box === 'in' ? 'open_message' : 'open_sent', { id }), onkeydown: (e) => { if (e.key === 'Enter') open(id); } },
  avatar(name), h('div', { class: 'main' }, h('div', { class: 't1' }, h('b', { class: 'cut' }, name), tag, h('span', { class: 'when' }, time(when))),
    h('div', { class: 't2' }, h('span', { class: 'cut' }, text), unread && h('span', { class: 'dot s-lan', style: 'width:8px;height:8px;background:var(--dot)', title: '읽지 않음' }))));
  const preview = (x) => [x.files.length && `파일 ${x.files.length}개`, x.text.trim().split('\n')[0] || x.note].filter(Boolean).join(' · ');
  async function draw() {
    const mine = box;
    const [inbox, sent] = await Promise.all([invoke('inbox'), invoke('sent_list')]);
    if (mine !== box) return;
    const unread = inbox.filter((m) => !m.read).length;
    readAll.hidden = box !== 'in' || !unread;
    put(seg, [['in', '받은 함', unread], ['out', '보낸 함', 0]].map(([k, t, n]) => h('button', { type: 'button', role: 'tab', 'aria-selected': String(box === k), class: box === k ? 'on' : '', onclick: () => { if (box !== k) { box = k; shut(); } } }, t, n > 0 && ` ${n}`)));
    const rows = box === 'in'
      ? inbox.filter((m) => hit(m.from_name, m.text, m.note, m.files.map((f) => f.name), m.group?.name || '')).map((m) => row(m.id, !m.read, m.from_name, m.ts, preview(m), m.group && h('span', { class: 'tag' }, m.group.name)))
      : sent.filter((s) => hit(names(s), s.text, s.files.map((f) => f.name), s.group || '')).map((s) => row(s.id, false, s.group || names(s), s.ts, preview(s), s.to.some((r) => !r.ok) ? h('span', { class: 'tag er' }, '실패') : s.to.some((r) => r.via === 'stored') && viaTag('stored')));
    const top = list.scrollTop;
    put(list, rows.length ? rows : h('div', { class: 'none mu' }, q.input.value.trim() ? '찾는 쪽지가 없습니다' : box === 'in' ? '받은 쪽지가 없습니다' : '보낸 쪽지가 없습니다'));
    list.scrollTop = top;
  }
  on('inbox sent', () => { if (el.isConnected) draw(); });
  invoke('me').then((x) => { noteView.me = x.meta.id; });
  return { el, show: () => { if (!opened) shut(); else draw(); } };
}

// ---------- groups
function groupsTab() {
  const list = h('div', { class: 'list' });
  const el = h('div', { class: 'pane' }, h('div', { class: 'tools wide' }, h('div', { style: 'flex:1', class: 'mu' }, '자주 함께 연락하는 사람을 묶어 한 번에 보냅니다.'), h('button', { type: 'button', class: 'primary', onclick: () => edit(null) }, '새 그룹')), list);
  function edit(g) {
    const sel = new Set(g ? g.members.map((x) => x.id) : []);
    const name = h('input', { value: g ? g.name : '', placeholder: '예: 개발팀', maxlength: 80 });
    const reveal = h('input', { type: 'checkbox', checked: g ? g.reveal : true });
    const err = h('div', { class: 'err' });
    const n = h('span', { class: 'mu' });
    const counted = () => { n.textContent = `${chosen(sel)}명 선택`; };
    const people = recipients(sel, { all: true, onchange: counted, exclude: 'groups' });
    people.el.style.height = 'min(340px, 42vh)';
    counted();
    dialog(g ? '그룹 편집' : '새 그룹', h('div', { class: 'form' }, h('label', { class: 'f' }, '그룹 이름', name),
      h('label', { class: 'check' }, reveal, h('span', {}, '받는 사람에게 그룹 이름과 함께 받은 사람 공개', h('small', {}, '전체 답장을 할 수 있습니다. 보낼 때마다 바꿀 수 있습니다.'))), people.el, n, err), { ok: g ? '저장' : '만들기', wide: true, onok: async () => {
      try { await invoke('save_group', { g: { id: g ? g.id : '', name: name.value, members: [...sel], reveal: reveal.checked } }); } catch (e) { err.textContent = errText(e); return false; }
    } });
  }
  /** Its members' accounts, on the connection that has most of them. */
  function groupChat(g) {
    const per = new Map();
    for (const m of g.members) {
      for (const u of D.users.filter((x) => x.account && Chat.conn(x.conn)?.chat && x.devices.some((d) => d.id === m.id))) per.set(u.conn, (per.get(u.conn) || new Set()).add(u.account));
    }
    const best = [...per].sort((a, b) => b[1].size - a[1].size)[0];
    if (!best) return toast('채팅을 할 수 있는 그룹원이 없습니다. 같은 릴레이 서버에 연결된 사람과 채팅할 수 있습니다');
    newChat(showRoom, { conn: best[0], members: [...best[1]], name: g.name });
  }
  async function draw() {
    const [gs, ds] = await Promise.all([invoke('groups'), invoke('departments')]);
    const who = (g) => [...new Set(g.members.map((m) => userOf(m.id)?.name || m.display))];
    const top = list.scrollTop;
    const btn = (icon, t, f, off) => h('button', { type: 'button', class: 'icon', title: t, 'aria-label': t, disabled: off, onclick: (e) => { e.stopPropagation(); f(e); } }, ic(icon, 15));
    put(list, h('div', { class: 'wide' }, gs.map((g) => {
      const send = () => invoke('open_group_compose', { id: g.id });
      const more = (e) => popMenu(e, [['pen', '쪽지 보내기', send], ['chat', '그룹 채팅 만들기', () => groupChat(g)], ['users', '편집', () => edit(g)], null, ['trash', '삭제', async () => { if (await ask('그룹 삭제', `'${g.name}' 그룹을 삭제합니다. 그룹원은 그대로 남습니다.`, '삭제')) invoke('delete_group', { id: g.id }); }, 'danger']]);
      return h('div', { class: 'row', role: 'button', tabindex: 0, ondblclick: send, oncontextmenu: more, onkeydown: (e) => { if (e.key === 'Enter' && e.target === e.currentTarget) send(); } }, h('div', { class: 'avatar plain' }, ic('group', 17)),
        h('div', { class: 'main' }, h('div', { class: 't1' }, h('b', { class: 'cut' }, g.name), h('span', { class: 'mu num' }, `${who(g).length}명`)), h('div', { class: 't2' }, h('span', { class: 'cut' }, who(g).join(', ')))),
        h('div', { class: 'do' }, btn('pen', '쪽지 보내기', send), btn('chat', '그룹 채팅 만들기', () => groupChat(g))), btn('more', '더 보기', (e) => more(e.currentTarget)));
    }), ds.length > 0 && [h('div', { class: 'sec' }, '부서', h('span', { style: 'font-weight:400' }, '관리자가 정한 묶음입니다')), ds.map((d) => {
      const ids = d.members.filter((x) => D.peers.find((p) => p.id === x)?.reach);
      return h('div', { class: 'row', role: 'button', tabindex: 0, ondblclick: () => writeTo(ids) }, h('div', { class: 'avatar plain' }, ic('users', 16)), h('div', { class: 'main' }, h('div', { class: 't1' }, h('b', { class: 'cut' }, d.name), h('span', { class: 'mu num' }, `${d.people}명`)), D.many && h('div', { class: 't2' }, d.label)),
        h('div', { class: 'do' }, btn('pen', '쪽지 보내기', () => writeTo(ids), !ids.length)));
    })]), !gs.length && !ds.length && blank('group', '아직 그룹이 없습니다', '그룹을 만들면 여러 사람에게 한 번에 쪽지를 보내거나 그룹 채팅을 시작할 수 있습니다.', h('button', { type: 'button', class: 'primary', onclick: () => edit(null) }, '새 그룹')));
    list.scrollTop = top;
  }
  on('groups peers relay', calm(async () => { if (el.isConnected) { await loadPeople(); draw(); } }));
  return { el, show: draw };
}

// ---------------------------------------------------------------- small windows: notes
async function popup() {
  const m = await invoke('get_message', { id: V.id });
  if (!m) return close();
  noteView.me = (await invoke('me')).meta.id;
  render(noteView(m, { popup: true, done: close }));
  document.addEventListener('keydown', (e) => { if (isSendKey(e)) $app.querySelector('.bar .primary').click(); });
}
async function sent() {
  const s = await invoke('get_sent', { id: V.id });
  if (!s) return close();
  render(sentView(s, { popup: true, done: close }));
}

const quote = (m) => ['----- 원본 쪽지 -----', `보낸 사람: ${m.from_name} (${new Date(m.ts).toLocaleString()})`, ...m.text.split('\n').map((l) => `> ${l}`)].join('\n');

async function compose() {
  const [s] = await Promise.all([invoke('get_settings'), loadPeople()]);
  const to = new Set(V.to);
  let files = [];
  let group = V.group ? (await invoke('groups')).find((g) => g.id === V.group) : null;
  if (V.group && !group) return close();
  let tried = false; // after a send attempt, `to` holds only the failures
  const orig = V.reply ? await invoke('get_message', { id: V.reply }) : null;
  const known = new Map(orig ? [[orig.from_id, orig.from_name], ...(orig.group?.members || []).map((m) => [m.id, m.name])] : []);
  const groupTo = () => { to.clear(); group.members.filter((x) => x.state !== 'off').forEach((x) => to.add(x.id)); };
  if (group) groupTo();
  const reveal = group && h('input', { type: 'checkbox', checked: group.reveal });
  // The cursor goes on top; signature and the quoted original sit below three blank lines.
  const below = [s.signature.trimEnd(), orig && quote(orig)].filter(Boolean).join('\n\n');
  const initial = (V.text || '') + (below ? `\n\n\n${below}` : '');
  const toEl = h('div', { class: 'to' });
  const info = h('div', { class: 'warn', hidden: true });
  const ta = h('textarea', { class: 'compose', placeholder: '내용을 입력하세요', 'aria-label': '내용', value: initial });
  const list = h('div', { class: 'files' });
  const prog = h('progress', { max: 1, value: 0, hidden: true });
  const status = h('span', { class: 'status mu' }, `${SEND_KEY}로 보내기`);
  const go = h('button', { type: 'button', class: 'primary', onclick: send }, '보내기');

  const nameOf = (id) => D.peers.find((p) => p.id === id)?.display || known.get(id) || id;
  /** Chosen devices, those of one person together. */
  function parts() {
    const out = new Map();
    for (const id of to) {
      const u = userOf(id);
      const k = u ? u.key : id;
      if (!out.has(k)) out.set(k, { name: u?.account ? u.name : nameOf(id), ids: [], total: u?.devices.length || 1, state: 'off' });
      const p = out.get(k);
      p.ids.push(id);
      p.state = bestState([p.state, D.peers.find((x) => x.id === id)?.state || 'off']);
      if (u?.account && p.ids.length === 1) p.device = u.devices.find((d) => d.id === id);
    }
    return [...out.values()];
  }
  function drawTo() {
    const ps = parts();
    const chip = (p) => h('span', { class: 'chip', title: p.ids.map(nameOf).join(', ') }, isAddr(p.ids[0]) ? null : dot(p.state), h('span', { class: 'cut' }, p.name, p.total > 1 && p.ids.length < p.total && p.device ? ` (${deviceName(p.device)}${p.ids.length > 1 ? ` 외 ${p.ids.length - 1}대` : ''})` : ''),
      h('button', { type: 'button', 'aria-label': `${p.name} 빼기`, onclick: () => { p.ids.forEach((x) => to.delete(x)); tried = true; drawTo(); } }, ic('x', 12)));
    const off = group ? group.members.filter((x) => x.state === 'off' && !to.has(x.id)).map((x) => x.display) : [];
    put(toEl, group && h('b', {}, group.name), ps.map(chip), h('button', { type: 'button', class: 'chip', onclick: add }, ic('plus', 14), '받는 사람'));
    const stored = ps.filter((p) => p.state === 'hold').map((p) => p.name);
    const dnd = ps.filter((p) => p.state === 'dnd').map((p) => p.name);
    const lines = [stored.length && `${stored.join(', ')}님은 오프라인입니다. 릴레이 서버에 보관했다가 접속하면 전달합니다.`, dnd.length && `${dnd.join(', ')}님은 방해금지 중입니다. 알림 없이 받은 함에 들어갑니다.`, off.length && `오프라인이라 제외: ${off.join(', ')}`].filter(Boolean);
    info.hidden = !lines.length;
    put(info, lines.map((l) => h('div', {}, l)));
    go.disabled = !to.size;
  }
  function add() {
    const sel = new Set(to);
    const r = recipients(sel, {});
    r.el.style.height = 'min(420px, 60vh)';
    dialog('받는 사람', r.el, { ok: '확인', onok: () => { to.clear(); sel.forEach((x) => to.add(x)); tried = true; drawTo(); ta.focus(); } });
  }
  function drawFiles() {
    put(list, files.map((f) => h('div', { class: 'file' }, ic('file', 16), h('span', { class: 'cut', title: f.path }, base(f.path) + (f.dir ? '/' : '')),
      h('span', { class: f.ok ? 'mu' : 'er' }, !f.ok ? '읽을 수 없음' : f.dir ? 'zip으로 압축해 보냄' : size(f.size)), iconBtn('x', '빼기', () => { files = files.filter((x) => x !== f); drawFiles(); }, { px: 14 }))));
  }
  async function addFiles(paths) {
    const fresh = paths.filter((p) => !files.some((f) => f.path === p));
    if (fresh.length) files.push(...(await invoke('stat_paths', { paths: fresh })));
    drawFiles();
  }
  const empty = () => (!ta.value.trim() || ta.value === initial) && !files.length;
  async function send() {
    if (go.disabled) return;
    if (empty() && !V.text) { status.className = 'status er'; status.textContent = '내용을 입력하거나 파일을 첨부하세요'; return ta.focus(); }
    go.disabled = true;
    status.className = 'status mu';
    status.textContent = '보내는 중…';
    const job = newId();
    const un = await listen('send-progress', ({ payload: p }) => {
      if (p.job !== job) return;
      if (p.zip) { status.textContent = `'${p.zip}' 압축하는 중…`; return; }
      prog.hidden = false;
      prog.value = p.total ? p.done / p.total : 0;
      status.textContent = `${p.to}: ${size(p.done)} / ${size(p.total)}`;
    });
    const res = await invoke('send_message', { job, to: [...to], text: ta.value, files: files.map((f) => f.path), group: group ? group.id : null, reveal: !!reveal?.checked });
    un();
    tried = true;
    const bad = res.filter((r) => !r.ok);
    if (!bad.length) return close();
    to.clear();
    bad.forEach((r) => to.add(r.to)); // retry only the failures
    drawTo();
    prog.hidden = true;
    status.className = 'status er';
    status.textContent = bad.map((r) => `${r.name}: ${r.error}`).join('\n');
  }
  ta.addEventListener('keydown', (e) => { if (isSendKey(e)) send(); });
  ta.addEventListener('paste', (e) => onPaste(e, async (l) => { try { addFiles(await keepPasted(l)); } catch (x) { toast(errText(x)); } }, async () => addFiles(await invoke('paste_native'))));
  onEscape = async () => { if (empty() || await ask('쪽지 닫기', '쓰던 내용을 버리고 닫습니다.', '버리기')) close(); };
  onDrop = addFiles;
  on('peers', async () => {
    await loadPeople();
    if (group && !tried) { group = (await invoke('groups')).find((g) => g.id === group.id) || group; groupTo(); }
    drawTo();
  });
  drawTo();
  render(toEl, info, reveal && h('label', { class: 'check' }, reveal, '그룹 이름과 함께 받은 사람 공개'), ta, list, prog,
    h('div', { class: 'bar' }, h('button', { type: 'button', class: 'icon', title: '파일 첨부 (끌어다 놓아도 됩니다)', 'aria-label': '파일 첨부', onclick: async () => addFiles(await invoke('pick_files')) }, ic('clip', 18)), status, go));
  addFiles(V.files);
  if (to.size) { ta.focus(); ta.setSelectionRange(0, 0); ta.scrollTop = 0; } else add();
}

async function pick() {
  const sel = new Set();
  const go = h('button', { type: 'button', class: 'primary', disabled: true, onclick: () => next() }, '쪽지 쓰기');
  const next = () => { if (sel.size) { invoke('open_compose', { to: [...sel], files: V.files, reply: null }); close(); } };
  const r = recipients(sel, { onpick: next, onchange: () => { go.disabled = !sel.size; go.textContent = sel.size ? `${chosen(sel)}명에게 쪽지 쓰기` : '쪽지 쓰기'; } });
  render(V.files.length > 0 && h('div', { class: 'file' }, ic('file', 16), h('span', { class: 'cut', title: V.files.join('\n') }, V.files.map(base).join(', ')), h('span', { class: 'mu' }, `${V.files.length}개`)), r.el, h('div', { class: 'bar' }, go));
  r.focus();
}

function recv() {
  const prog = h('progress', { max: 1, value: 0 });
  const info = h('div', { class: 'mu cut' }, `0 / ${size(V.total)}`);
  on('recv-progress', (p) => {
    if (p.id !== V.id) return;
    prog.value = p.total ? p.done / p.total : 0;
    info.textContent = `${size(p.done)} / ${size(p.total)} · ${p.file}`;
  });
  render(h('div', {}, h('b', {}, V.from), `님이 파일 ${V.count}개를 보내는 중입니다`), prog, info, h('div', { style: 'flex:1' }),
    h('div', { class: 'bar' }, h('button', { type: 'button', onclick: () => { invoke('cancel_recv', { id: V.id }); close(); } }, '받지 않기')));
}

// The corner notification. A newer message takes the place of the one shown.
function corner() {
  $app.className = '';
  let timer = 0;
  const draw = (v) => {
    clearTimeout(timer);
    timer = setTimeout(close, 6000);
    const open = () => { invoke('open_main', { tab: 'chat', focus: { conn: v.conn, room: v.room } }); close(); };
    render(h('div', { class: 'corner', role: 'button', tabindex: 0, onclick: open, onmouseenter: () => clearTimeout(timer), onmouseleave: () => { timer = setTimeout(close, 2500); } }, avatar(v.from),
      h('div', { class: 'main' }, h('b', { class: 'cut', style: 'display:block' }, v.title ? `${v.from} · ${v.title}` : v.from), h('div', { class: 'two' }, v.text)), iconBtn('x', '닫기', (e) => { e.stopPropagation(); close(); })));
  };
  on('toast', draw);
  draw(V);
}

// ---------------------------------------------------------------- settings
/** Cards like on the phone. A change applies at once; text when its field is left. */
async function settings() {
  $app.className = '';
  let s = await invoke('get_settings');
  const me = await invoke('me');
  let last = Promise.resolve(true); // saves one after the other
  /** Resolves to whether it was taken. */
  const save = (patch) => (last = last.then(async () => {
    try { await invoke('save_settings', { s: { ...s, ...patch } }); } catch (e) { toast(errText(e)); return false; }
    s = await invoke('get_settings');
    return true;
  }));
  const card = (title, ...kids) => h('div', { class: 'card' }, title && h('h3', {}, title), kids);
  const hint = (text) => h('div', { class: 'mu small' }, text);
  const field = (label, input) => h('label', { class: 'f' }, label, input);
  const line = (label, small, input) => h('label', { class: 'switch' }, h('span', {}, label, small && h('small', {}, small)), input);
  const toggle = (k, label, small) => {
    const i = h('input', { type: 'checkbox', role: 'switch', checked: s[k], onchange: async () => { await save({ [k]: i.checked }); i.checked = s[k]; } });
    return line(label, small, i);
  };
  /** A text or number field: `read` turns what was typed into the value, null if it is none. */
  const typed = (k, input, read = (v) => v) => {
    input.value = s[k];
    input.addEventListener('change', async () => {
      const v = read(input.value);
      if (v !== null) await save({ [k]: v });
      if (document.activeElement !== input) input.value = s[k];
    });
    if (input.tagName === 'INPUT') input.addEventListener('keydown', (e) => { if (e.key === 'Enter' && !composing(e)) input.blur(); });
    return input;
  };
  const number = (k, label, small, min, max, step = 1) => line(label, small, typed(k, h('input', { type: 'number', min, max, step }), (v) => {
    const n = step === 1 ? parseInt(v, 10) : parseFloat(v);
    return Number.isFinite(n) ? Math.min(max, Math.max(min, n)) : null;
  }));
  /** One of a few: `options` are [value, label, what it means]. */
  const choose = (label, options, value, pick) => {
    const el = h('div', { class: 'form', style: 'gap:8px' });
    const draw = () => {
      const v = value();
      const note = options.find((o) => o[0] === v)?.[2];
      put(el, h('div', { class: 'seg', role: 'radiogroup', 'aria-label': label }, options.map(([k, t]) => h('button', { type: 'button', role: 'radio', 'aria-checked': String(k === v), class: k === v ? 'on' : '',
        onclick: async () => { if (k === value()) return; await pick(k); draw(); el.querySelector('.on')?.focus(); } }, t))), note && hint(note));
    };
    draw();
    el.redraw = draw;
    return el;
  };
  const option = (label, k, options) => choose(label, options, () => s[k], (v) => save({ [k]: v }));

  const face = h('div', { class: 'face' });
  const drawFace = () => put(face, avatar(s.name, { online: 'online', dnd: 'dnd', offline: 'off' }[s.status]), h('div', { class: 'main' }, h('b', { class: 'cut' }, s.name), h('div', { class: 'mu small cut' }, me.meta.host || '이 컴퓨터')));
  drawFace();
  const status = choose('내 상태', [['online', '온라인', '새 쪽지와 채팅을 바로 알려 줍니다.'], ['dnd', '방해금지', '알림 없이 받고, 다른 사람에게 방해금지로 보입니다.'], ['offline', '오프라인', '다른 사람에게 오프라인으로 보입니다.']],
    () => s.status, async (v) => { await invoke('set_status', { status: v }); s.status = v; drawFace(); });
  on('status', async () => { s.status = (await invoke('get_settings')).status; status.redraw(); drawFace(); });
  const nameWarn = h('div', { class: 'warn', hidden: true });
  const name = typed('name', h('input', { maxlength: 64 }));
  name.addEventListener('input', async () => {
    const taken = await invoke('name_taken', { name: name.value });
    nameWarn.hidden = !taken;
    nameWarn.textContent = taken ? `같은 네트워크에 '${name.value.trim()}' 사용자가 이미 있습니다.` : '';
  });
  name.addEventListener('change', () => last.then(() => { drawFace(); nameWarn.hidden = true; }));
  // Linux with NVIDIA (src-tauri/src/gpu.rs): applied when the app starts.
  const gpuNote = h('div', { class: 'warn form', style: 'gap:8px' }, '앱을 다시 시작하면 적용됩니다.', h('button', { type: 'button', class: 'self0', onclick: () => invoke('restart') }, '지금 다시 시작'));
  const drawGpu = () => { gpuNote.hidden = !me.gpu?.choice || s.gpu_direct === me.gpu.active; };
  const gpuCard = () => {
    const i = h('input', { type: 'checkbox', role: 'switch', checked: s.gpu_direct, onchange: async () => {
      await save({ gpu_direct: i.checked });
      i.checked = s.gpu_direct;
      drawGpu();
      if (!gpuNote.hidden && await ask('앱 다시 시작', 'GPU 설정은 앱을 다시 시작해야 적용됩니다. 쓰던 쪽지와 보내는 중인 파일은 사라집니다.', '다시 시작', false)) invoke('restart');
    } });
    drawGpu();
    return card('화면 가속', line('GPU 직접 표시 (NVIDIA)', '그린 화면을 메모리로 복사하지 않고 바로 표시해 CPU를 덜 씁니다. 켠 뒤 앱이 바로 꺼지면 다음 실행 때 자동으로 해제됩니다', i), gpuNote);
  };
  const dir = typed('download_dir', h('input', { spellcheck: false }));
  const relayBox = h('div', { class: 'form' });
  drawRelay(relayBox);
  on('relay', () => drawRelay(relayBox));

  /** New versions of the app (src-tauri/src/updater.rs). */
  const updateCard = () => {
    const box = h('div', { class: 'form' });
    const draw = async () => {
      const u = await invoke('update_status');
      const go = (label, anyway, cls = 'primary') => h('button', { type: 'button', class: cls, onclick: () => invoke('update_install', { anyway }).catch((e) => toast(errText(e))) }, label);
      const state = u.fixed ? '이렇게 실행한 앱은 자동으로 업데이트할 수 없습니다'
        : u.phase === 'checking' ? '확인하는 중…'
          : u.phase === 'loading' ? `${u.version} 내려받는 중… ${size(u.done)} / ${size(u.total)}`
            : u.phase === 'ready' ? (u.manual ? `${u.version} 버전을 받았습니다. 관리자 권한이 필요해 직접 설치해야 합니다` : u.failed ? `${u.version} 버전을 자동으로 설치하지 못했습니다. 직접 설치해 보세요` : `${u.version} 버전을 받았습니다. 자리를 비우거나 앱을 끌 때 설치합니다`)
              : u.phase === 'blocked' ? `${u.version} 버전으로 업데이트하면 다음 서버에 연결할 수 없습니다: ${u.blocked.join(', ')}. 서버를 먼저 업데이트해 달라고 관리자에게 알려 주세요`
                : s.update_from === 'off' ? '자동 업데이트를 껐습니다' : !u.sources.some((x) => x.has) ? '연결된 서버 중 업데이트를 주는 서버가 없습니다' : u.checked ? `최신 버전입니다 · ${time(u.checked)} 확인` : '곧 확인합니다';
      const pick = h('select', { 'aria-label': '업데이트 받을 서버', onchange: async () => { await save({ update_from: pick.value }); invoke('update_check').catch(() => {}); draw(); } },
        [['', '자동 (가장 새 버전)'], ...u.sources.map((x) => [x.id, `${x.label}${x.has ? '' : ' (업데이트를 주지 않음)'}`]), ['off', '업데이트하지 않음']].map(([v, t]) => h('option', { value: v, selected: v === s.update_from }, t)));
      put(box, h('div', {}, h('b', {}, `PopupMessenger ${u.current}`), h('div', { class: u.phase === 'blocked' || u.failed ? 'warn' : 'mu small', style: 'margin-top:4px' }, state), u.error && h('div', { class: 'err small' }, u.error)),
        u.phase === 'loading' && h('progress', { max: u.total || 1, value: u.done }),
        u.version && u.notes && h('details', {}, h('summary', { class: 'mu' }, '바뀐 점'), h('div', { class: 'body small', style: 'padding-top:6px' }, u.notes)),
        !u.fixed && [field('받을 서버', pick), h('div', { class: 'bar', style: 'justify-content:flex-start' }, u.phase === 'ready' && go(u.manual ? '설치' : '지금 설치하고 다시 시작', false), u.phase === 'blocked' && go('그래도 업데이트', true, 'danger'),
          h('button', { type: 'button', disabled: ['checking', 'loading'].includes(u.phase), onclick: () => invoke('update_check').catch(() => {}) }, '지금 확인'))]);
    };
    on('update relay', calm(draw, 200));
    draw();
    return card('업데이트', box);
  };

  const PAGES = [
    ['users', '내 정보', () => [
      card(null, face, field('이름', name), nameWarn, field('서명 (새 쪽지와 답장 끝에 붙습니다)', typed('signature', h('textarea', { rows: 3, placeholder: '예: 홍길동 / 개발팀 내선 1234' })))),
      card('내 상태', status, toggle('auto_online', '다시 시작하면 온라인으로 표시')),
      card('사용자를 두 번 누르면', option('사용자를 두 번 누르면', 'dblclick', [['note', '쪽지 쓰기'], ['chat', '채팅 열기', '채팅할 수 없는 사람에게는 쪽지를 씁니다.']]))]],
    ['layout', '모양', () => [
      card('화면 테마', choose('화면 테마', [['system', '시스템', '컴퓨터의 밝은 화면, 어두운 화면 설정을 따릅니다. 어두울 때는 OLED 블랙입니다.'], ['light', '밝게', '항상 밝게 봅니다.'], ['dark', '어둡게', '항상 어둡게 봅니다.'], ['oled', 'OLED 블랙', '배경을 완전한 검은색으로 합니다.']],
        () => Theme.now.mode, (v) => Theme.set(v))),
      card('첫 화면', option('첫 화면', 'start_tab', TABS.map(([v, , t]) => [v, t, '앱을 열면 이 화면부터 보입니다.']))),
      card('사용자 화면', toggle('show_mine', '내 기기 보이기'), toggle('show_recent', '최근 연락 보이기'), number('recent_max', '최근 연락 최대 인원', '', 1, 30),
        number('people_max', '한 번에 표시할 사용자 수', '넘는 사람은 "더 보기"나 검색으로 찾습니다. 너무 크면 느려질 수 있습니다', 10, 1000)),
      card('사용자 목록 순서', option('사용자 목록 순서', 'people_order', [['lan', 'LAN 먼저', '같은 네트워크에 있는 사람이 위에 보입니다.'], ['relay', '릴레이 먼저', '릴레이로 접속한 사람이 위에 보입니다.'], ['hide_lan', 'LAN 숨김', '릴레이 계정이 없는 사람은 가립니다.'], ['hide_relay', '릴레이 숨김', '같은 네트워크에 없는 사람은 가립니다.']]))]],
    ['bell', '알림과 실행', () => [
      card('알림', toggle('notify', '새 쪽지와 채팅 알리기', '끄면 트레이 아이콘에 빨간 점만 표시합니다'),
        me.os !== 'linux' && h('button', { type: 'button', class: 'self0', onclick: () => invoke('open_notification_settings').catch((x) => toast(errText(x))) }, `${me.os === 'macos' ? 'macOS' : 'Windows'} 알림 설정 열기`)),
      card('채팅', toggle('link_preview', '링크 미리보기 보내기', '보낸 링크의 제목과 그림을 이 컴퓨터가 가져와 메시지에 붙입니다')),
      card('쪽지가 오면', option('쪽지가 오면', 'note_notify', [[false, '창 바로 띄우기', '화면 가운데, 다른 창 위에 열립니다.'], [true, '알림으로 알리기', '알림을 누르면 쪽지가 열립니다.']])),
      updateCard(),
      card('실행', toggle('autostart', '로그인할 때 자동 실행', '창을 열지 않고 트레이에서 기다립니다')),
      card('메모리', option('메모리', 'perf_mode', [[false, '효율 모드', '창을 닫으면 메모리를 바로 돌려줍니다.'], [true, '성능 모드', '창 하나를 미리 준비해 바로 엽니다. 메모리를 더 씁니다.']])),
      me.gpu?.choice && gpuCard()]],
    ['folder', '파일', () => [
      card('받은 파일', field('저장 위치', h('div', { class: 'inline' }, dir, h('button', { type: 'button', onclick: async () => { const d = await invoke('pick_dir'); if (d) { await save({ download_dir: d }); dir.value = s.download_dir; } } }, '바꾸기'))),
        toggle('split_folders', '쪽지마다 폴더를 따로 만들기', '보낸 사람과 날짜로 이름을 붙입니다')),
      card('받기 한도', number('max_files', '쪽지당 최대 파일 수', '', 0, 10000), number('max_file_gb', '파일당 최대 크기 (GB)', '', 0, 1e6, 'any'), hint(`디스크 여유 ${size(me.meta.free_space)} · 지금 받을 수 있는 크기 ${size(me.meta.max_file_size)}`)),
      me.os !== 'linux' && card(null, toggle('context_menu', me.os === 'macos' ? 'Finder 빠른 동작에 추가' : '탐색기 우클릭 메뉴에 추가', '파일이나 폴더에서 "Send using PopupMessenger"'))]],
    ['device', '네트워크', () => [
      card(null, toggle('show_host', '컴퓨터 이름 보기', '끄면 이름이 같은 사람을 이름-xxxx로 구분합니다')),
      card('탐색', field('추가 탐색 주소 (자동으로 보이지 않는 컴퓨터)', typed('extra_hosts', h('input', { placeholder: '예: 10.0.1.23, 10.0.2.5:55001', spellcheck: false }))), number('scan_span', '탐색 포트 수', '55000부터', 1, 1000), hint(`이 컴퓨터의 포트: ${me.port}`))]],
    ['server', '릴레이 서버', () => relayBox],
  ].map(([icon, name, make]) => ({ icon, name, el: h('div', { class: 'page' }, h('h2', {}, name), make()) }));
  const nav = h('nav');
  const show = (i) => {
    PAGES.forEach((p, j) => { p.el.hidden = i !== j; });
    put(nav, PAGES.map((p, j) => h('button', { type: 'button', class: i === j ? 'on' : '', title: p.name, 'aria-current': i === j ? 'page' : null, onclick: () => show(j) }, ic(p.icon, 16), p.name)), h('div', { class: 'version' }, `버전 ${me.version}`));
  };
  // A field still being typed in counts too.
  win.onCloseRequested?.(async () => {
    document.activeElement?.blur?.();
    await Promise.race([last, new Promise((r) => setTimeout(r, 1500))]);
  });
  render(h('div', { class: 'settings' }, nav, h('div', { class: 'pages' }, PAGES.map((p) => p.el))));
  show(0);
}

// ---------------------------------------------------------------- relay
const ENC = { plain: '평문 (암호화 없음)', tls: '서버 통신 암호화 (TLS)', e2ee: '종단간 암호화' };
const AUTH = { password: '사용자 이름 + 비밀번호', none: '계정 없음 (기기 단위 등록)' };
const REG = { closed: '닫힘 (관리자가 만든 계정만)', approval: '승인제', open: '열림' };
const CONN = { online: ['s-online', '연결됨'], connecting: ['s-off', '연결하는 중…'], pending: ['s-hold', '승인 대기'], error: ['s-dnd', '연결 안 됨'], off: ['s-off', '꺼짐'] };
const fp = (hex) => (hex || '').toUpperCase().match(/.{1,4}/g)?.join(' ') || '';
const kv = (rows) => h('div', { class: 'kv' }, rows.filter(Boolean).flatMap(([k, v]) => [h('span', {}, k), h('span', { class: 'sel' }, v)]));
function policyRows(p) {
  const days = (n) => (n ? `${n}일` : '계속');
  return [
    ['암호화', ENC[p.encryption] || p.encryption],
    ['첨부파일', p.relay_max_files ? `${p.relay_max_files}개 · 파일당 ${size(p.relay_max_file_size)}` : '중계하지 않음'],
    ['쪽지 보관', `받을 때까지 최대 ${p.retention_hours.text}시간 · 첨부 ${p.retention_hours.files}시간`],
    p.chat && ['채팅', p.chat.enabled ? `대화 ${days(p.chat.text_days)} 보관 · 첨부 ${days(p.chat.files_days)}` : '사용 안 함'],
    p.force_relay && ['경로', p.block_direct_outsiders ? '릴레이 경유 강제 · 서버 밖 사용자 직접 전송 금지' : '릴레이 경유 강제'],
  ];
}

const opened = new Set(); // connections whose details are open, kept across redraws
async function drawRelay(box) {
  const r = await invoke('relay_info');
  const add = h('div', {}, h('button', { type: 'button', class: r.conns.length ? '' : 'primary', onclick: () => invoke('open_relay_setup') }, r.conns.length ? '서버 추가' : '릴레이 서버 연결'));
  if (!r.conns.length) return put(box, h('p', { class: 'mu' }, '릴레이 서버에 연결하면 다른 네트워크에 있거나 꺼져 있는 사람에게도 쪽지를 보내고, 채팅을 할 수 있습니다.'), add);
  if (r.conns.length === 1) opened.add(r.conns[0].id);
  put(box, r.conns.map((c, i) => drawConn(c, r.device, i === 0 && r.conns.length > 1)), add);
}

function drawConn(r, device, first) {
  const [cls, label] = CONN[r.state] || CONN.off;
  const p = r.policy || {};
  const changed = r.key_changed || [];
  const title = r.tenancy_name || r.tenancy || r.server_name || r.url;
  const d = h('details', { class: 'conn', open: opened.has(r.id), ontoggle: () => (d.open ? opened.add(r.id) : opened.delete(r.id)) },
    h('summary', {}, h('span', { class: `dot ${cls}` }), h('div', {}, h('b', {}, title), h('small', { class: r.state === 'error' ? 'er' : '' }, [label, r.username && `@${r.username}`, r.message].filter(Boolean).join(' · '))), ic('down', 16)),
    h('div', { class: 'in' },
      changed.length > 0 && h('div', { class: 'warn' }, `보안 키가 바뀐 기기가 있습니다: ${changed.map((c) => `${c.name} (${fp(c.fingerprint)})`).join(', ')}. 상대에게 직접 확인한 뒤 수락하세요. 수락하기 전에는 종단간 암호화로 보내지 않습니다. `,
        h('a', { onclick: () => invoke('relay_accept_keys', { id: r.id }) }, '새 키 수락')),
      h('div', { class: 'inline', style: 'align-items:center' }, h('div', {}, h('div', { class: 'mu', style: 'font-size:12px' }, '계정 이름 (채팅과 사용자 목록)'), h('b', {}, r.display || r.username || '—')), h('button', { type: 'button', class: 'mini', disabled: r.state !== 'online', onclick: () => accountName(r.id, r.display) }, '바꾸기')),
      holdControl(r),
      kv([
        ['서버', `${r.server_name || '(이름 없음)'} · ${r.url}`],
        ['Tenancy', r.tenancy ? `${r.tenancy_name || r.tenancy} (${r.tenancy})` : '지정 안 함'],
        r.address && ['내 주소', h('span', { class: 'mono', title: '다른 조직의 사람은 이 주소로 나에게 보낼 수 있습니다' }, r.address)],
        ['연락처', `${r.contacts}명${r.departments ? ` · 부서 ${r.departments}개` : ''}`],
        ...(p.encryption ? policyRows(p) : []),
        p.encryption === 'e2ee' && ['내 보안 키', h('span', { class: 'mono' }, fp(r.my_key))],
      ]),
      h('details', {}, h('summary', { class: 'mu' }, '연결 정보'), h('div', { style: 'height:8px' }), kv([
        r.server_version && ['서버 버전', h('span', { class: 'mono' }, r.server_version)],
        ['연결 방식', [/^https?:\/\//i.test(r.url) ? 'WebSocket' : 'TCP', r.tls ? 'TLS' : '암호화 안 됨'].join(' · ')],
        r.tls && ['인증서 지문', h('span', { class: 'mono' }, fp(r.fingerprint))],
        ['계정 ID', h('span', { class: 'mono' }, r.account || '—')],
        ['기기 ID', h('span', { class: 'mono' }, device)],
        first && ['LAN 알림', '이 연결의 계정을 LAN에 알립니다'],
      ])),
      h('div', { class: 'bar' }, h('button', { type: 'button', onclick: () => invoke('relay_reconnect', { id: r.id }) }, '다시 연결'),
        h('button', { type: 'button', class: 'danger', onclick: async () => {
          if (await ask('연결 해제', `'${title}'의 연락처와 채팅이 이 컴퓨터에서 사라집니다. 서버에 저장된 채팅은 다시 연결하면 돌아옵니다.`, '연결 해제')) invoke('relay_disconnect', { id: r.id });
        } }, '연결 해제'))));
  return d;
}

// "Relay receive": whether the server keeps notes for this device (or every device
// of the account) while it is offline. Stored on the server, so all devices see it.
const HOLD = [
  ['allow', '받기', '꺼져 있는 동안 온 쪽지를 서버가 보관했다가 접속하면 전달합니다.'],
  ['device_off', '이 기기만 끄기', '이 기기가 꺼져 있으면 쪽지를 보관하지 않습니다. 다른 기기는 그대로입니다.'],
  ['all_off', '모든 기기 끄기', '내 기기가 꺼져 있으면 쪽지를 보관하지 않습니다.'],
];
function holdControl(r) {
  if (r.hold == null) return null;
  return h('div', { class: 'form', style: 'gap:6px' }, h('div', { class: 'mu', style: 'font-size:12px' }, '꺼져 있을 때 온 쪽지'),
    h('div', { class: 'seg', role: 'radiogroup' }, HOLD.map(([mode, label]) => h('button', { type: 'button', role: 'radio', 'aria-checked': String(mode === r.hold), class: mode === r.hold ? 'on' : '', disabled: r.state !== 'online',
      onclick: () => invoke('relay_hold', { id: r.id, mode }).catch((x) => toast(errText(x))) }, label))),
    h('div', { class: 'mu', style: 'font-size:12px' }, HOLD.find((x) => x[0] === r.hold)?.[2]));
}

// Setup window: server address -> confirm identity -> account -> done.
async function relaysetup() {
  let probe = null;
  let tenancy = '';
  const err = h('div', { class: 'err' });
  const page = (i, body, ...buttons) => render(h('div', { class: 'steps' }, ['서버', '확인', '로그인', '완료'].map((t, j) => h('span', { class: j === i ? 'on' : j < i ? 'done' : '' }, t))),
    h('div', { class: 'grow form', style: 'padding:6px 2px' }, body, err), h('div', { class: 'bar' }, buttons));
  const busy = (btn, text) => { const was = btn.textContent; btn.disabled = true; btn.textContent = text; return () => { btn.disabled = false; btn.textContent = was; }; };
  const btn = (label, f, cls = '') => h('button', { type: 'button', class: cls, onclick: f }, label);
  const enter = (inputs, f) => inputs.forEach((i) => i.addEventListener('keydown', (e) => { if (e.key === 'Enter' && !composing(e)) f(); }));

  function stepAddr(value = '') {
    err.textContent = '';
    const url = h('input', { value, placeholder: 'https://relay.example.com', spellcheck: false });
    const tn = h('input', { value: tenancy, placeholder: 'example', spellcheck: false });
    const next = btn('다음', go, 'primary');
    async function go() {
      err.textContent = '';
      if (!url.value.trim()) return url.focus();
      tenancy = tn.value.trim().toLowerCase();
      if (!/^[a-z0-9-]{2,32}$/.test(tenancy)) { err.textContent = tenancy ? 'Tenancy ID는 영문 소문자, 숫자, -로 된 2~32자입니다' : 'Tenancy ID를 입력하세요'; return tn.focus(); }
      const free = busy(next, '연결하는 중…');
      try { probe = await invoke('relay_probe', { url: url.value, tenancy }); stepConfirm(); } catch (x) { err.textContent = errText(x); free(); }
    }
    enter([url, tn], go);
    page(0, [h('p', {}, '관리자에게 받은 주소와 Tenancy ID를 입력하세요.'), h('label', { class: 'f' }, '서버 주소', url), h('label', { class: 'f' }, 'Tenancy ID (서버 안에서 조직을 구분하는 이름)', tn),
      h('p', { class: 'mu' }, 'https:// 없이 주소만 쓰면 TCP로 직접 연결합니다 (기본 포트 45443).')], btn('취소', close), next);
    url.focus();
  }

  function stepConfirm() {
    err.textContent = '';
    const s = probe.server || {}, p = probe.policy || {}, t = probe.tenancy || {};
    page(1, [
      h('div', { class: 'card' }, h('b', { style: 'font-size:15px' }, t.name || s.name || probe.url), kv([['서버', `${s.name || '(이름 없음)'} · ${probe.url}`], ['가입', REG[p.registration] || p.registration], ...policyRows(p)])),
      probe.tls ? (probe.trusted ? h('p', { class: 'mu' }, '공인 인증서로 확인된 서버입니다.')
        : h('div', { class: 'warn' }, h('div', {}, '자체 서명 인증서입니다. 아래 지문이 관리자가 알려 준 지문과 같은지 확인하세요.'), h('div', { class: 'mono sel', style: 'margin-top:6px' }, fp(probe.fingerprint))))
        : h('div', { class: 'warn' }, '이 서버와의 연결은 암호화되지 않습니다. 쪽지와 파일이 네트워크에 그대로 노출되므로 신뢰할 수 있는 내부망에서만 쓰세요.'),
      !(probe.features || []).includes('tenancy') && h('div', { class: 'warn' }, 'Tenancy를 지원하지 않는 이전 버전 서버입니다. 입력한 Tenancy ID는 쓰이지 않습니다.')],
    btn('이전', () => stepAddr(probe.url)), btn(probe.trusted ? '계속' : '신뢰하고 계속', () => stepAuth(), 'primary'));
  }

  async function join(mode, user = '', pass = '') {
    const r = await invoke('relay_join', { url: probe.url, tls: probe.tls, fingerprint: probe.fingerprint, tenancy, mode, user, pass });
    stepDone(r);
  }

  function stepAuth(tab = 'login') {
    err.textContent = '';
    const p = probe.policy || {};
    if (p.auth === 'none') {
      const go = btn('이 기기 등록', async () => { err.textContent = ''; const free = busy(go, '등록하는 중…'); try { await join('device'); } catch (x) { err.textContent = errText(x); free(); } }, 'primary');
      return page(2, [h('p', {}, '이 서버는 계정 없이 기기 단위로 등록합니다. 이름과 상태는 이 앱의 설정을 그대로 씁니다.'),
        p.registration === 'closed' && h('div', { class: 'warn' }, '새 기기를 받지 않는 서버입니다. 관리자가 허용하지 않았다면 등록되지 않습니다.'), p.registration === 'approval' && h('p', { class: 'mu' }, '관리자가 승인하면 연결됩니다.')], btn('이전', stepConfirm), go);
    }
    const canRegister = p.registration !== 'closed';
    if (!canRegister) tab = 'login';
    const user = h('input', { autocomplete: 'username', spellcheck: false });
    const pass = h('input', { type: 'password', autocomplete: tab === 'login' ? 'current-password' : 'new-password' });
    const pass2 = h('input', { type: 'password', autocomplete: 'new-password' });
    const sso = probe.tenancy?.sso;
    const go = btn(tab === 'login' ? '로그인' : '가입 신청', submit, sso && tab === 'login' ? '' : 'primary');
    async function submit() {
      if (go.disabled) return;
      if (!user.value.trim() || !pass.value) { err.textContent = '사용자 이름과 비밀번호를 입력하세요'; return; }
      if (tab === 'register' && pass.value !== pass2.value) { err.textContent = '비밀번호가 서로 다릅니다'; return; }
      err.textContent = '';
      const free = busy(go, '로그인하는 중…');
      try { await join(tab, user.value, pass.value); } catch (x) { err.textContent = errText(x); free(); }
    }
    enter([user, pass, pass2], submit);
    page(2, [
      sso && [btn('SSO로 로그인', stepSso, 'primary'), h('div', { class: 'or' }, '또는')],
      canRegister && h('div', { class: 'seg' }, [['login', '로그인'], ['register', p.registration === 'open' ? '가입' : '가입 신청']].map(([k, t]) => h('button', { type: 'button', class: tab === k ? 'on' : '', onclick: () => stepAuth(k) }, t))),
      h('label', { class: 'f' }, '사용자 이름', user), h('label', { class: 'f' }, '비밀번호 또는 기기 연결 코드', pass), tab === 'register' && h('label', { class: 'f' }, '비밀번호 확인', pass2),
      h('p', { class: 'mu' }, [tab === 'register' && p.registration === 'approval' && '관리자가 승인하면 자동으로 연결됩니다.', '비밀번호는 저장하지 않으며, 다음부터는 이 기기로 자동 로그인합니다.', !canRegister && !sso && '계정은 관리자에게 요청하세요.'].filter(Boolean).join(' '))],
    btn('이전', stepConfirm), go);
    if (!sso) user.focus();
  }

  // The browser signs in; this window shows the code to compare and waits.
  let run = 0;
  async function stepSso() {
    err.textContent = '';
    const mine = ++run;
    const where = { url: probe.url, tls: probe.tls, fingerprint: probe.fingerprint, tenancy };
    const back = btn('취소', () => { run++; stepAuth(); });
    page(2, h('p', {}, '브라우저를 여는 중…'), back);
    try {
      const a = await invoke('relay_sso', where);
      if (mine !== run) return;
      page(2, [h('p', {}, '열린 브라우저에서 로그인한 뒤, 아래와 같은 코드가 보이면 허용하세요.'), h('div', { class: 'card' }, h('div', { class: 'code sel' }, a.code)), h('p', { class: 'mu' }, '허용하면 이 창이 자동으로 넘어갑니다.')], btn('브라우저 다시 열기', () => invoke('open_url', { url: a.url }).catch((x) => { err.textContent = errText(x); })), back);
      let lost = 0;
      while (mine === run) {
        try {
          const r = await invoke('relay_sso_wait', { ...where, poll: a.poll });
          lost = 0;
          if (r.user && mine === run) { await win.setFocus().catch(() => {}); return await join('login', r.user, r.pass); }
        } catch (x) {
          // The network may drop for a moment; an answer from the server is final.
          if (Date.now() > a.expires || !/연결|시간/.test(errText(x)) || ++lost > 20) throw x;
          await new Promise((f) => setTimeout(f, 2000));
        }
      }
    } catch (x) { if (mine === run) { stepAuth(); err.textContent = errText(x); } }
  }

  function stepDone(r) {
    err.textContent = '';
    const name = probe.tenancy?.name || probe.server?.name || '릴레이 서버';
    page(3, r.state === 'online' ? blank('check', `${name}에 연결했습니다`, '이제 다른 네트워크에 있는 사람과도 쪽지와 채팅을 주고받을 수 있습니다.') : blank('server', '승인을 기다리고 있습니다', `${r.message || '가입 신청이 접수되었습니다.'} 관리자가 승인하면 자동으로 연결됩니다.`), btn('닫기', close, 'primary'));
  }
  stepAddr();
}

// ---------------------------------------------------------------- boot
const ChatHost = {
  touch: false,
  dialog, toast,
  lan: true,
  lanState: (id) => D.peers.find((p) => p.id === id)?.state || 'off',
  contacts: (conn) => D.contacts.get(conn) || [],
  pickFiles: async () => asFiles(await invoke('pick_files')),
  takeFiles: async (files) => asFiles(await keepPasted(files)),
  pasteNative: async () => asFiles(await invoke('paste_native')),
  dropFile: (f) => invoke('paste_drop', { ref: f.ref }),
  unsent: (on) => { if (on !== ChatHost.held) { ChatHost.held = on; invoke('unsent', { on }); } },
  viewing: (conn, room) => invoke('chat_viewing', { conn, room }),
  /** Over the room; Escape closes it like a dialog. */
  panel: (el, room) => {
    const shut = async () => {
      const i = layers.indexOf(shut);
      if (i < 0) return;
      layers.splice(i, 1);
      rest.forEach((x) => { x.inert = false; });
      if (still.matches) el.remove(); else { el.classList.add('out'); setTimeout(() => el.remove(), 180); }
    };
    const rest = [...room.el.children];
    rest.forEach((x) => { x.inert = true; });
    room.el.append(el);
    layers.push(shut);
    return shut;
  },
  still: async (f) => { await invoke('video_open', { ref: f.ref }); return videoStill(T.core.convertFileSrc(f.ref)); },
};
// The title bar goes with the page.
// New windows follow the system by themselves; telling them to would make them light on Linux.
let framed = null;
Theme.watch(({ mode, dark }) => {
  const want = mode === 'system' ? null : dark ? 'dark' : 'light';
  if (want === framed) return;
  framed = want;
  win.setTheme?.(want).catch(() => {});
});
const views = { main, room: roomView, popup, sent, compose, pick, recv, settings, relaysetup, toast: corner };

// Renders first and only then shows the window, so a pre-warmed (spare) window
// never flashes blank. Showing an already visible window is a no-op.
async function boot(v) {
  V = v;
  setTimeout(() => invoke('gpu_works'), 5000);
  $app.className = 'pop';
  try { await (views[v.v] || main)(); } finally { if (v.v !== 'toast') win.show().then(() => win.setFocus()).catch(() => {}); }
}

if (window.__SPARE) {
  window.__boot = boot;
  invoke('spare_ready');
} else {
  boot(window.__VIEW || { v: 'main' });
}
