'use strict';
// PopupMessenger mobile. One page: the setup screen until the phone has joined a relay
// server, then tabs (people, chats, notes, groups) with layers stacked on top (a chat
// room, reading, writing, settings). Layers are history entries, so the Android back
// button closes them. The phone may have several relay connections (a server and a
// tenancy each); contacts and recipients carry their connection.
const $app = document.getElementById('app');
const $layers = document.getElementById('layers');

// Android draws edge to edge without CSS safe-area values; the native side reports
// the system bars and the keyboard here (mobile/plugin, NativePlugin.load).
window.__pmInsets = (top, bottom, left, right, ime) => {
  const r = document.documentElement.style;
  r.setProperty('--top', `${top}px`);
  r.setProperty('--left', `${left}px`);
  r.setProperty('--right', `${right}px`);
  r.setProperty('--bottom', `${ime > 0 ? 0 : bottom}px`);
  r.setProperty('--kb', `${ime}px`);
  document.documentElement.toggleAttribute('data-kb', ime > 0);
  document.activeElement?.scrollIntoView?.({ block: 'nearest' });
};
// iOS lays the keyboard over the page and pushes the page up, header and all: make the
// page as high as what is left instead.
if (CSS.supports('-webkit-touch-callout', 'none') && window.visualViewport) {
  const v = window.visualViewport;
  const fit = () => {
    const kb = Math.round(document.documentElement.clientHeight - v.height);
    const open = kb > 80 && v.scale < 1.01;
    const r = document.documentElement;
    r.style.setProperty('--kb', `${open ? kb : 0}px`);
    if (open) r.style.setProperty('--bottom', '0px'); else r.style.removeProperty('--bottom');
    r.toggleAttribute('data-kb', open);
    if (window.scrollY || v.offsetTop) window.scrollTo(0, 0);
  };
  v.addEventListener('resize', fit);
  v.addEventListener('scroll', fit);
}
/** Something was shared to the app, or a notification tapped. */
window.__pmLaunch = () => takeLaunch();

const newSetup = () => ({ step: 1, addr: '', tenancy: '', probe: null, mode: 'login', err: '', busy: false, sso: null });
const S = {
  version: '', platform: '',
  settings: {}, relay: { linked: false, connections: [] },
  contacts: [], departments: [], inbox: [], sent: [], groups: [],
  screen: '', tab: 'people', box: 'in',
  setup: newSetup(),
  // Adding another connection from settings (the setup screen with a way back).
  adding: false,
  search: { people: '', chat: '', notes: '' },
  popups: [],
};

let toastTimer = 0;
function toast(text) {
  const t = document.getElementById('toast');
  t.textContent = text;
  t.classList.add('on');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => t.classList.remove('on'), 2800);
}
const textBtn = (label, onclick, extra = {}) => h('button', { type: 'button', class: 'icon text', onclick, ...extra }, label);
const btn = (label, onclick, cls = '', extra = {}) => h('button', { type: 'button', class: `btn ${cls}`, onclick, ...extra }, label);
const handle = (u) => u && h('span', { class: 'mu cut' }, `@${u}`);
const fp = (s) => (s || '').toUpperCase().match(/.{1,4}/g)?.join(' ') || '';
const kv = (rows) => h('div', { class: 'kv' }, rows.filter(Boolean).flatMap(([k, v]) => [h('span', {}, k), h('span', { class: 'sel' }, v)]));
const plainInput = { autocapitalize: 'off', autocorrect: 'off', spellcheck: false };

// Connections. Messages and recipients saved before there were several name none:
// they belong to the first.
const conns = () => S.relay.connections || [];
const connId = (id) => id || conns()[0]?.id || '';
const connOf = (id) => conns().find((c) => c.id === connId(id));
const multi = () => conns().length > 1;
/** Which connection something belongs to, shown only when there are several. */
const connTag = (id) => multi() && connOf(id) && h('span', { class: 'tag' }, connOf(id).label);
const contactOf = (conn, acc) => S.contacts.find((c) => c.conn === connId(conn) && c.account === acc);
/** The address of a sender who is not in the contacts (another tenancy). */
const strangerAddr = (m) => (m.from_address && !contactOf(m.conn, m.from) ? m.from_address : '');
/** Recipients are {conn, to, name}; this tells them apart. */
const rkey = (t) => `${connId(t.conn)}|${t.to}`;
const dest = (c) => ({ conn: c.conn, to: c.account, name: c.name });
const TENANCY_RE = /^[a-z0-9](?:[a-z0-9-]{0,30}[a-z0-9])$/;

// ---------------------------------------------------------------- layers & history

const layers = [];
let popWaiters = [];

function pushLayer(el, opts = {}) {
  const L = { el, ...opts };
  const below = under(el);
  layers.push(L);
  $layers.append(el);
  slideUnder(below, false);
  history.pushState({ depth: layers.length }, '');
  return L;
}
/** What a page (not a sheet) slides over: it moves a little too. */
const under = (el) => (el.classList.contains('modal') ? null : layers[layers.length - 1]?.el || $app);
function slideUnder(el, back) {
  if (!el || still.matches) return;
  const at = ['translateX(0)', 'translateX(-22%)'];
  el.animate({ transform: back ? at.reverse() : at }, { duration: 260, easing: 'cubic-bezier(.22, .9, .3, 1)' });
}
/** A closed layer leaves the way it came. */
function leave(el) {
  if (still.matches) return el.remove();
  el.classList.add('out');
  setTimeout(() => el.remove(), 240);
}

/** Closes the top layer (through history, like the back button). */
function popLayer() {
  return new Promise((resolve) => {
    if (!layers.length) return resolve();
    popWaiters.push(resolve);
    history.back();
  });
}
window.addEventListener('popstate', () => {
  const L = layers.pop();
  if (L) {
    slideUnder(under(L.el), true);
    leave(L.el);
    L.onClose?.();
    layers[layers.length - 1]?.onTop?.();
  }
  const w = popWaiters;
  popWaiters = [];
  w.forEach((f) => f());
});
async function closeAllLayers() { while (layers.length) await popLayer(); }
/** Closes everything above and including `L`. */
async function closeLayer(L) { while (layers.includes(L)) await popLayer(); }

/** A sheet from the bottom with buttons. `onok` returning false keeps it open. */
function dialog(title, body, { ok, danger, onok, onclose } = {}) {
  let L;
  const shut = () => closeLayer(L);
  const box = h('div', { class: 'sheet', role: 'dialog', 'aria-label': title || '메뉴' },
    title && h('header', {}, h('b', { class: 'cut' }, title), iconBtn('x', '닫기', shut, { px: 20 })),
    h('div', { class: 'content' }, body),
    ok && h('div', { class: 'btns' }, btn('취소', shut), btn(ok, async () => { if ((await onok?.()) !== false) shut(); }, `primary${danger ? ' danger' : ''}`)));
  L = pushLayer(h('div', { class: 'layer modal', onclick: (e) => { if (e.target === e.currentTarget) shut(); } }, box), { onClose: onclose });
  return shut;
}
/** A yes/no question (WKWebView has no confirm()). Back = no. */
const ask = (title, text, ok, danger = true) => new Promise((resolve) => {
  let yes = false;
  dialog(title, h('p', {}, text), { ok, danger, onok: () => { yes = true; }, onclose: () => resolve(yes) });
});
const menuSheet = (title, items) => {
  const shut = dialog(title, h('div', { class: 'menu' }, items.filter(Boolean).map(([icon, label, f, cls]) =>
    h('button', { type: 'button', class: cls || '', onclick: async () => { await shut(); f(); } }, ic(icon, 20), label))));
};
function page(title, right) {
  return h('div', { class: 'layer' }, h('div', { class: 'top' }, iconBtn('back', '뒤로', () => popLayer(), { px: 24 }), h('h1', { class: 'cut' }, title), right));
}

// ---------------------------------------------------------------- data

async function loadRelay() { S.relay = await invoke('relay_info'); }
async function loadContacts() {
  [S.contacts, S.departments] = S.relay.linked ? await Promise.all([invoke('contacts'), invoke('departments')]) : [[], []];
}
async function loadMessages() {
  const m = await invoke('messages');
  Object.assign(S, { inbox: m.inbox, sent: m.sent, groups: m.groups || [] });
}

function route() {
  const r = S.relay;
  const want = !r.linked || S.adding ? 'setup' : (r.state === 'pending' || r.state === 'fatal') ? 'blocked' : 'main';
  if (want !== S.screen) {
    S.screen = want;
    if (want !== 'main') closeAllLayers();
  }
  if (want === 'setup') drawSetup();
  else if (want === 'blocked') drawBlocked();
  else drawMain();
}

// ---------------------------------------------------------------- setup (joining a relay)

function drawSetup() {
  const st = S.setup;
  const steps = h('div', { class: 'steps' }, [1, 2, 3].map((i) => h('i', { class: i <= st.step ? 'on' : '' })));
  const body = st.step === 1 ? setupAddress(st) : st.step === 2 ? setupConfirm(st) : st.sso ? setupSso(st) : setupAccount(st);
  put($app, h('div', { class: 'scroll' }, h('div', { class: 'pad', style: 'padding-top:calc(var(--top) + 24px)' }, steps, body)));
}
const setupErr = (st) => st.err && h('div', { class: 'err' }, st.err);

function setupAddress(st) {
  const tenancy = h('input', { ...plainInput, autocomplete: 'off', placeholder: 'example', value: st.tenancy, enterkeyhint: 'next', maxlength: 32, oninput: (e) => { st.tenancy = e.target.value; }, onkeydown: (e) => { if (e.key === 'Enter') next(); } });
  const addr = h('input', { ...plainInput, type: 'url', inputmode: 'url', placeholder: 'https://relay.example.com', value: st.addr, enterkeyhint: 'next', oninput: (e) => { st.addr = e.target.value; }, onkeydown: (e) => { if (e.key === 'Enter') tenancy.focus(); } });
  const next = async () => {
    const tn = st.tenancy.trim().toLowerCase();
    st.err = !st.addr.trim() ? '서버 주소를 입력하세요' : !tn ? 'Tenancy ID를 입력하세요' : !TENANCY_RE.test(tn) ? "Tenancy ID는 영문 소문자, 숫자, '-'로 된 2~32자입니다" : '';
    if (st.err) return drawSetup();
    st.tenancy = tn;
    st.busy = true;
    drawSetup();
    try {
      st.probe = await invoke('probe', { url: st.addr.trim(), tenancy: tn });
      st.step = 2;
      st.mode = st.probe.policy?.auth === 'password' ? 'login' : 'device';
    } catch (e) { st.err = errText(e); }
    st.busy = false;
    drawSetup();
  };
  return [
    S.adding ? h('div', { class: 'hero' }, h('h1', {}, '서버 추가'), h('div', { class: 'mu' }, '다른 서버나, 같은 서버의 다른 조직에 함께 연결합니다.'))
      : h('div', { class: 'hero' }, h('img', { src: 'icon.png', alt: '' }), h('h1', {}, 'PopupMessenger'), h('div', { class: 'mu' }, '릴레이 서버에 연결해 쪽지와 채팅을 시작하세요.')),
    h('div', { class: 'card' }, h('label', { class: 'f' }, '서버 주소', addr), h('label', { class: 'f' }, 'Tenancy ID', tenancy),
      h('div', { class: 'mu small' }, '둘 다 관리자에게 받은 값을 입력하세요. Tenancy ID는 서버 안에서 조직을 구분하는 이름입니다.'), setupErr(st),
      btn(st.busy ? '확인하는 중…' : '다음', next, 'primary', { disabled: st.busy })),
    S.adding && btn('취소', () => { S.adding = false; S.setup = newSetup(); route(); }),
  ];
}

function setupConfirm(st) {
  const p = st.probe;
  const pol = p.policy || {};
  const enc = { plain: '없음', tls: '통신 구간 (TLS)', e2ee: '종단간 암호화' }[pol.encryption] || '-';
  const reg = { closed: '관리자가 만든 계정만', approval: '신청 후 관리자 승인', open: '누구나 가입' }[pol.registration] || '-';
  return [
    h('div', { class: 'hero' }, h('h1', {}, p.tenancy?.name || p.server?.name || '릴레이 서버'), h('div', { class: 'mu' }, p.url)),
    h('div', { class: 'card' },
      kv([['서버', p.server?.name || '-'], ['가입', reg], ['암호화', enc], pol.chat && ['채팅', pol.chat.enabled ? (pol.chat.text_days ? `${pol.chat.text_days}일 보관` : '계속 보관') : '사용 안 함']]),
      !p.tenancy && h('div', { class: 'warn' }, 'Tenancy를 지원하지 않는 이전 버전 서버입니다. Tenancy ID 없이 연결합니다.'),
      !p.tls ? h('div', { class: 'warn' }, '암호화되지 않은 연결입니다. 신뢰할 수 있는 네트워크에서만 사용하세요.')
        : p.trusted ? h('div', { class: 'mu small' }, '공인 인증서로 확인된 서버입니다.')
          : h('div', { class: 'warn' }, '자체 서명 인증서입니다. 아래 지문이 관리자에게 받은 지문과 같은지 확인하세요.', h('div', { class: 'mono sel', style: 'margin-top:6px' }, fp(p.fingerprint)))),
    h('div', { class: 'btns' }, btn('뒤로', () => { st.step = 1; st.err = ''; drawSetup(); }), btn('계속', () => { st.step = 3; st.err = ''; drawSetup(); }, 'primary')),
  ];
}

const setupWhere = (st) => ({ url: st.probe.url, tls: st.probe.tls, fingerprint: st.probe.fingerprint || '', tenancy: st.tenancy });
async function joinRelay(st, mode, user, pass, name) {
  await invoke('join', { ...setupWhere(st), mode, user, pass, name: name || user });
  if (S.adding) toast(`${st.probe.tenancy?.name || st.probe.server?.name || '릴레이 서버'}에 연결했습니다`);
  S.adding = false;
  S.setup = newSetup();
  await boot();
}

function setupAccount(st) {
  const p = st.probe;
  const pol = p.policy || {};
  const password = pol.auth === 'password';
  const canRegister = password && pol.registration && pol.registration !== 'closed';
  const sso = password && p.tenancy?.sso;
  const f = st.form || (st.form = { user: '', pass: '', pass2: '', name: S.settings.name || '' });
  const field = (label, key, attrs = {}) => h('label', { class: 'f' }, label, h('input', { value: f[key], ...plainInput, ...attrs, oninput: (e) => { f[key] = e.target.value; } }));
  const go = async () => {
    const name = f.name.trim() || f.user.trim();
    st.err = password && (!f.user.trim() || !f.pass) ? '사용자 이름과 비밀번호를 입력하세요' : st.mode === 'register' && f.pass !== f.pass2 ? '비밀번호가 서로 다릅니다' : !name ? '이름을 입력하세요' : '';
    if (st.err) return drawSetup();
    st.busy = true;
    drawSetup();
    try { return await joinRelay(st, st.mode, f.user, f.pass, name); } catch (e) { st.err = errText(e); }
    st.busy = false;
    drawSetup();
  };
  const action = { login: '로그인', register: pol.registration === 'open' ? '가입하고 시작' : '가입 신청', device: '이 기기 등록' }[st.mode];
  const to = (mode) => () => { st.mode = mode; st.err = ''; drawSetup(); };
  return [
    h('div', { class: 'hero' }, h('h1', {}, p.tenancy?.name || p.server?.name || '릴레이 서버'), h('div', { class: 'mu' }, password ? '로그인하면 이 휴대폰이 내 기기로 등록됩니다.' : '이 휴대폰을 서버에 기기로 등록합니다.')),
    sso && [btn('SSO로 로그인', () => startSso(st), 'primary', { disabled: st.busy }), h('div', { class: 'or' }, '또는')],
    h('div', { class: 'card' },
      canRegister && h('div', { class: 'seg' }, h('button', { type: 'button', class: st.mode === 'login' ? 'on' : '', onclick: to('login') }, '로그인'), h('button', { type: 'button', class: st.mode === 'register' ? 'on' : '', onclick: to('register') }, pol.registration === 'open' ? '가입' : '가입 신청')),
      password && field('사용자 이름', 'user', { enterkeyhint: 'next', autocomplete: 'username' }),
      password && field(st.mode === 'login' ? '비밀번호 또는 기기 연결 코드' : '비밀번호', 'pass', { type: 'password', autocomplete: st.mode === 'register' ? 'new-password' : 'current-password' }),
      st.mode === 'register' && field('비밀번호 확인', 'pass2', { type: 'password', autocomplete: 'new-password' }),
      field('표시 이름', 'name', { placeholder: password ? '비워 두면 사용자 이름' : '다른 사람에게 보이는 이름', autocapitalize: 'words' }),
      st.mode === 'register' && pol.registration === 'approval' && h('div', { class: 'mu small' }, '관리자가 승인하면 앱을 쓸 수 있습니다.'),
      setupErr(st),
      btn(st.busy ? '연결하는 중…' : action, go, sso && st.mode === 'login' ? '' : 'primary', { disabled: st.busy })),
    btn('뒤로', () => { st.step = 2; st.err = ''; drawSetup(); }),
  ];
}

// The browser signs in; this screen shows the code to compare and waits.
async function startSso(st) {
  const name = st.form?.name.trim() || '';
  const run = (st.sso = { code: '' });
  st.err = '';
  drawSetup();
  try {
    const a = await invoke('sso', setupWhere(st));
    if (st.sso !== run) return;
    Object.assign(run, a);
    drawSetup();
    while (st.sso === run) {
      try {
        const r = await invoke('sso_wait', { ...setupWhere(st), poll: a.poll });
        if (r.user && st.sso === run) return await joinRelay(st, 'login', r.user, r.pass, name);
      } catch (e) {
        // Behind the browser the phone may cut the connection; an answer from the server is final.
        if (Date.now() > a.expires || !/연결|시간|닿을/.test(errText(e))) throw e;
        await new Promise((f) => setTimeout(f, 1500));
      }
    }
  } catch (e) {
    if (st.sso !== run) return;
    st.sso = null;
    st.err = errText(e);
    drawSetup();
  }
}
const setupSso = (st) => [
  h('div', { class: 'hero' }, h('h1', {}, '브라우저에서 로그인'), h('div', { class: 'mu' }, '로그인한 뒤 아래와 같은 코드가 보이면 허용을 누르고 이 앱으로 돌아오세요.')),
  h('div', { class: 'card' }, h('div', { class: 'code sel' }, st.sso.code || '· · ·')),
  h('div', { class: 'btns' }, btn('취소', () => { st.sso = null; drawSetup(); }), btn('브라우저 열기', () => invoke('open_url', { url: st.sso.url }).catch((e) => toast(errText(e))), 'primary', { disabled: !st.sso.url })),
];

// ---------------------------------------------------------------- blocked (pending approval, rejected)

/** Every connection waits for an admin or was refused. */
function drawBlocked() {
  const pending = S.relay.state === 'pending';
  const remove = async (c) => {
    if (!await ask('연결 지우기', `'${c.label}' 연결을 지웁니다.`, '지우기')) return;
    await invoke('unlink', { conn: c.id });
    await boot();
  };
  put($app, h('div', { class: 'scroll' }, h('div', { class: 'pad', style: 'padding-top:calc(var(--top) + 48px)' },
    h('div', { class: 'hero' }, ic(pending ? 'server' : 'lock', 44), h('h1', {}, pending ? '관리자 승인을 기다리는 중' : '서버에 로그인할 수 없습니다')),
    conns().map((c) => h('div', { class: 'card' }, h('b', {}, c.label), h('div', { class: 'mu small' }, c.url), h('div', {}, c.message),
      h('div', { class: 'mu small' }, c.state === 'pending' ? '승인되면 자동으로 시작합니다.' : '관리자에게 계정과 기기 상태를 확인하세요.'), btn('연결 지우기', () => remove(c), 'small danger'))),
    btn(pending ? '지금 다시 확인' : '다시 시도', () => { invoke('reconnect', {}); toast('다시 확인하는 중입니다'); }, 'primary'), btn('다른 서버 연결', () => { S.adding = true; route(); }))));
}

// ---------------------------------------------------------------- main (tabs)

const TABS = [['people', 'users', '사용자'], ['chat', 'chat', '채팅'], ['notes', 'note', '쪽지'], ['groups', 'group', '그룹']];

/** One line for the connection that most needs attention. */
function connBar() {
  const name = (c) => (multi() ? `${c.label}: ` : '');
  const retry = (c) => h('button', { type: 'button', onclick: () => invoke('reconnect', { conn: c.id }) }, '다시 시도');
  const bad = conns().find((c) => ['error', 'pending', 'fatal'].includes(c.state));
  if (bad) return h('div', { class: 'connbar bad' }, h('span', {}, `${name(bad)}${bad.message || CONN[bad.state]}`), retry(bad));
  const waiting = conns().find((c) => c.state !== 'online');
  if (waiting) return h('div', { class: 'connbar' }, h('span', {}, `${name(waiting)}서버에 연결하는 중…`));
  const note = conns().find((c) => c.message);
  return note && h('div', { class: 'connbar bad' }, h('span', {}, `${name(note)}${note.message}`));
}

function searchBox(key, placeholder) {
  return h('div', { class: 'search' }, ic('search', 17), h('input', { id: 'search', type: 'search', placeholder, 'aria-label': placeholder, value: S.search[key], ...plainInput, enterkeyhint: 'search',
    oninput: (e) => { S.search[key] = e.target.value; drawMain(); } }));
}

let drawnTab = '';
let drawnBox = '';
function drawMain() {
  const prev = $app.querySelector('.scroll');
  const kept = prev && prev.dataset.key === S.tab + S.box ? prev.scrollTop : 0;
  const active = document.activeElement;
  const caret = active?.id === 'search' ? active.selectionStart : -1;
  const unread = S.inbox.filter((m) => !m.read).length;
  const view = { people: peopleTab, chat: chatTab, notes: notesTab, groups: groupsTab }[S.tab]();
  const scroll = h('div', { class: `scroll${view.fab ? ' fabbed' : ''}`, 'data-key': S.tab + S.box }, view.body);
  // Another tab comes in from its side; redrawing the same one stays still.
  const go = TABS.findIndex((t) => t[0] === S.tab) - TABS.findIndex((t) => t[0] === drawnTab);
  const moved = drawnTab && go ? (go > 0 ? ' from-right' : ' from-left') : drawnBox !== S.box && S.tab === 'notes' ? (S.box === 'out' ? ' from-right' : ' from-left') : '';
  drawnTab = S.tab;
  drawnBox = S.box;
  scroll.className += moved;
  put($app,
    h('div', { class: 'top' }, h('h1', {}, TABS.find((t) => t[0] === S.tab)[2]), view.actions, iconBtn('gear', '설정', openSettings, { px: 22 })),
    connBar(), view.head,
    h('div', { class: 'stage' }, view.sub, scroll, view.fab && h('button', { type: 'button', class: 'fab', 'aria-label': view.fab[1], onclick: view.fab[2] }, ic(view.fab[0], 24))),
    h('nav', { class: 'tabs' }, TABS.map(([id, icon, label]) => h('button', { type: 'button', class: S.tab === id ? `on${moved && go ? ' hop' : ''}` : '', 'aria-current': S.tab === id ? 'page' : null, onclick: () => { if (S.tab !== id) { S.tab = id; drawMain(); } } },
      ic(icon, 22), label, id === 'notes' ? count(unread) : id === 'chat' ? count(Chat.unread()) : null))));
  scroll.scrollTop = kept;
  if (caret >= 0) {
    const s = document.getElementById('search');
    s?.focus();
    s?.setSelectionRange(caret, caret);
  }
}

// ---------- people
const opened = new Set();
let allMine = false;
let peopleMax = 100; // drawn at once
const matches = (c, q) => !q || `${c.name} ${c.username} ${c.devices.map((d) => `${d.name} ${d.host}`).join(' ')}`.toLowerCase().includes(q.toLowerCase().replace(/^@/, ''));
const deptMatches = (d, q) => !q || (d.name || '').toLowerCase().includes(q.toLowerCase()) || d.id.includes(q.toLowerCase());
const isAddress = (q) => /^[^@\s]+.*@[^@\s]+:[^@\s]+$/.test(q);
const canChat = (conn) => Chat.conn(connId(conn))?.chat;
const write = (to) => openCompose({ to });
const chatWith = (c) => directChat(c.conn, c.account, openRoom);
const tapPerson = (c) => (S.settings.tap === 'chat' && canChat(c.conn) || !c.devices.length ? chatWith(c) : write([dest(c)]));

/** Looks up an exact username on the servers (needed on "lookup" servers). */
async function lookupUser(q, after) {
  try {
    const c = await invoke('lookup', { query: q });
    await loadContacts();
    after(c);
  } catch (e) { toast(errText(e)); }
}
/** Checks a typed address with its server; `after` gets a recipient. */
async function resolveAddress(q, after) {
  toast('주소를 확인하는 중입니다');
  try { const r = await invoke('resolve', { address: q }); after({ conn: r.conn, to: r.to, name: r.name }); } catch (e) { toast(errText(e)); }
}
/** Everyone in a department, as recipients. */
async function deptMembers(d) {
  try { const list = await invoke('dept_members', { conn: d.conn, id: d.id }); await loadContacts(); return list; } catch (e) { toast(errText(e)); return []; }
}
const plainRow = (icon, title, sub, onclick, extra) => h('div', { class: 'row', role: 'button', tabindex: 0, onclick }, h('div', { class: 'avatar plain' }, ic(icon, 19)),
  h('div', { class: 'main' }, h('div', { class: 't1' }, h('b', { class: 'cut' }, title), extra), sub && h('div', { class: 't2' }, h('span', { class: 'cut' }, sub))));
/** What a search can find beyond the contacts: an address, or an exact username. */
function searchRows(q, pick) {
  if (!q) return null;
  if (isAddress(q)) return plainRow('search', q, '다른 조직의 주소 — 눌러서 확인', () => resolveAddress(q, pick));
  const name = q.replace(/^@/, '');
  if (S.contacts.some((c) => c.username?.toLowerCase() === name.toLowerCase())) return null;
  return plainRow('search', `'${name}' 서버에서 찾기`, '사용자 이름이 정확히 같아야 합니다', () => lookupUser(q, (c) => pick(dest(c))));
}

const deviceRow = (c, d, onclick) => h('div', { class: `row sub${d.state === 'off' ? ' dim' : ''}`, role: 'button', tabindex: 0, onclick }, dot(d.state), h('div', { class: 'main' }, h('div', { class: 't1' }, h('span', { class: 'cut' }, d.host && d.host !== d.name ? `${d.name || '기기'} · ${d.host}` : d.name || d.host || '기기')),
  h('div', { class: 't2' }, h('span', { class: 'cut' }, STATE[d.state] + (d.key_changed ? ' · 보안 키 바뀜' : '')))));
function personRow(c, sub) {
  const key = `${c.conn}|${c.account}`;
  const open = !sub && opened.has(key);
  const row = h('div', { class: `row${c.state === 'off' ? ' dim' : ''}`, role: 'button', tabindex: 0, onclick: () => tapPerson(c) }, avatar(c.name, c.state),
    h('div', { class: 'main' }, h('div', { class: 't1' }, h('b', { class: 'cut' }, c.name || c.username || '이름 없음'), handle(c.username), connTag(c.conn)),
      h('div', { class: 't2' }, h('span', { class: 'cut' }, sub || STATE[c.state] + (c.devices.length > 1 ? ` · 기기 ${c.devices.length}대` : '')))),
    canChat(c.conn) && S.settings.tap !== 'chat' && iconBtn('chat', `${c.name}과 채팅하기`, (e) => { e.stopPropagation(); chatWith(c); }, { px: 20 }),
    S.settings.tap === 'chat' && c.devices.length > 0 && iconBtn('pen', `${c.name}에게 쪽지 쓰기`, (e) => { e.stopPropagation(); write([dest(c)]); }, { px: 20 }),
    !sub && c.devices.length > 0 && iconBtn('right', open ? '기기 접기' : '기기별로 보기', (e) => { e.stopPropagation(); open ? opened.delete(key) : opened.add(key); drawMain(); }, { px: 20, class: `fold${open ? ' open' : ''}`, 'aria-expanded': String(open) }));
  return [row, open && c.devices.map((d) => deviceRow(c, d, () => write([{ conn: c.conn, to: `${c.account}/${d.id}`, name: `${c.name} (${d.name || d.host || '기기'})` }])))];
}

/** The last five people written to or heard from, by note or chat. */
function recentPeople() {
  const seen = [
    ...S.inbox.map((m) => ({ conn: connId(m.conn), acc: m.from, ts: m.ts, what: '받은 쪽지' })),
    ...S.sent.flatMap((s) => s.to.filter((r) => r.ok).map((r) => ({ conn: connId(r.conn), acc: r.to.split('/')[0], ts: s.ts, what: '보낸 쪽지' }))),
    ...Chat.rooms.filter((r) => r.kind === 'direct' && r.last && others(r).length === 1).map((r) => ({ conn: r.conn, acc: others(r)[0].account, ts: r.ts, what: '채팅' })),
  ].sort((a, b) => b.ts - a.ts);
  const out = new Map();
  for (const x of seen) {
    const c = contactOf(x.conn, x.acc);
    if (!c || c.me || out.has(c)) continue;
    out.set(c, `${x.what} · ${time(x.ts)}`);
    if (out.size === 5) break;
  }
  return [...out];
}

function peopleTab() {
  const q = S.search.people.trim();
  const people = S.contacts.filter((c) => !c.me && matches(c, q));
  const mine = S.contacts.filter((c) => c.me).flatMap((c) => c.devices.map((d) => ({ c, d }))).filter(({ d }) => !q || `${d.name} ${d.host}`.toLowerCase().includes(q.toLowerCase()));
  const recent = q ? [] : recentPeople();
  const depts = q ? S.departments.filter((d) => deptMatches(d, q)) : [];
  const more = mine.length - 3;
  const online = people.filter((c) => ['online', 'dnd'].includes(c.state)).length;
  return {
    actions: iconBtn('refresh', '새로 고침', () => { invoke('refresh'); toast('새로 고치는 중입니다'); }, { px: 20 }),
    head: searchBox('people', '이름, 부서, @사용자 이름 또는 주소'),
    body: [
      searchRows(q, (t) => write([t])),
      mine.length > 0 && [h('div', { class: 'sec' }, '내 기기'), (allMine || q ? mine : mine.slice(0, 3)).map(({ c, d }) => {
        const label = d.host && d.host !== d.name ? `${d.name || '기기'} · ${d.host}` : d.name || d.host || '기기';
        return h('div', { class: `row${d.state === 'off' ? ' dim' : ''}`, role: 'button', tabindex: 0, onclick: () => write([{ conn: c.conn, to: `${c.account}/${d.id}`, name: label }]) }, avatar(d.host || d.name, d.state), h('div', { class: 'main' }, h('div', { class: 't1' }, h('b', { class: 'cut' }, label), connTag(c.conn)), h('div', { class: 't2' }, h('span', { class: 'cut' }, STATE[d.state]))));
      }), more > 0 && !q && h('button', { type: 'button', class: 'link', onclick: () => { allMine = !allMine; drawMain(); } }, allMine ? '접기' : `${more}대 더 보기`)],
      recent.length > 0 && [h('div', { class: 'sec' }, '최근 연락'), recent.map(([c, sub]) => personRow(c, sub))],
      depts.length > 0 && [h('div', { class: 'sec' }, '부서'), depts.map(deptRow)],
      people.length > 0 && [h('div', { class: 'sec' }, q ? '검색 결과' : '사용자', h('span', {}, q ? people.length : `${online}명 접속 중 · 전체 ${people.length}명`)), people.slice(0, peopleMax).map((c) => personRow(c)),
        people.length > peopleMax && h('button', { type: 'button', class: 'link', onclick: () => { peopleMax += 100; drawMain(); } }, `${people.length - peopleMax}명 더 있습니다 · 더 보기`)],
      !q && !people.length && !mine.length && blank('users', '아직 연락처가 없습니다', conns().some((c) => c.policy?.contacts === 'lookup') ? '이 서버는 찾은 사람만 보여 줍니다. 위에서 사용자 이름으로 찾아보세요.' : '이 서버에 가입한 사람이 여기에 나타납니다.'),
    ],
  };
}
const deptRow = (d) => plainRow('users', d.name || d.id, `${d.members ? `${d.members}명` : '부서'} · 모두에게 쪽지`, async () => { const to = await deptMembers(d); if (to.length) write(to); }, connTag(d.conn));

// ---------- chats
let chatHits = { q: '', list: [] }; // messages found in all rooms
let chatFinding = 0;
function findInChats(q) {
  if (chatHits.q === q) return;
  chatHits = { q, list: q ? chatHits.list : [] };
  clearTimeout(chatFinding);
  if (q) chatFinding = setTimeout(async () => { const list = await findMessages(q).catch(() => []); if (chatHits.q === q) { chatHits.list = list; drawMain(); } }, 200);
}
function chatTab() {
  const q = S.search.chat.trim().toLowerCase();
  findInChats(q);
  const found = q && chatHits.list.length > 0 && [h('div', { class: 'sec' }, '메시지'), chatHits.list.map((x) => hitRow(x, searchWords(q), true, async () => { await openRoom(x.conn, x.room); shown?.view.goTo(x.id); }))];
  const rooms = Chat.listed().filter((r) => !q || `${roomTitle(r)} ${r.members.map((m) => `${m.name} ${m.username}`).join(' ')}`.toLowerCase().includes(q));
  const usable = Chat.usable().length > 0;
  return {
    head: Chat.listed().length > 0 && searchBox('chat', '채팅방, 메시지 검색'),
    fab: usable && ['plus', '새 채팅', () => newChat(openRoom)],
    body: rooms.length || found ? [rooms.map((r) => { const e = roomRow(r, { onclick: () => openRoom(r.conn, r.id) }); longPress(e, () => menuSheet(roomTitle(r), roomMenu(r))); return e; }), found] : q ? h('div', { class: 'none mu' }, '찾는 채팅방이나 메시지가 없습니다')
      : usable ? blank('chat', '대화를 시작해 보세요', '채팅은 서버에 저장되어 내 모든 기기에서 이어집니다.')
        : conns().some((c) => c.state === 'online') ? blank('server', '이 서버에서는 채팅을 쓸 수 없습니다', '관리자가 채팅을 꺼 두었거나, 서버를 업데이트해야 합니다.') : blank('server', '서버에 연결하는 중입니다'),
  };
}

let shown = null; // the open room's {view, layer}
async function openRoom(conn, id, files = [], text = '') {
  if (shown && shown.view.conn === conn && shown.view.id === id) {
    while (layers[layers.length - 1] !== shown.layer) await popLayer();
    shown.view.addFiles(files);
    return;
  }
  if (shown) await closeLayer(shown.layer);
  await Chat.load();
  if (!Chat.room(conn, id)) return toast('없는 채팅방입니다');
  if (text) drafts.set(`${conn}/${id}`, text);
  const view = chatRoom(conn, id, { left: iconBtn('back', '뒤로', () => popLayer(), { px: 24 }) });
  // Opened again after having been deleted: stays until used.
  const mine = { view, fresh: !!Chat.room(conn, id).hidden };
  mine.layer = pushLayer(h('div', { class: 'layer' }, view.el), { onClose: () => { view.close(); if (shown === mine) shown = null; } });
  shown = mine;
  view.focus();
  if (files.length) view.addFiles(files);
}

// ---------- notes
function viaTag(r) {
  return !r.ok ? h('span', { class: 'tag fail' }, '실패') : r.via === 'stored' ? h('span', { class: 'tag stored' }, '보관 중') : h('span', { class: 'tag' }, '전달됨');
}
function notesTab() {
  const q = S.search.notes.trim().toLowerCase();
  const hit = (...x) => !q || x.flat().join('\n').toLowerCase().includes(q);
  const unread = S.inbox.filter((m) => !m.read).length;
  const names = (s) => s.to.map((r) => r.name).join(', ');
  const preview = (x) => [x.files.length && `파일 ${x.files.length}개`, x.text.trim().split('\n')[0] || x.note].filter(Boolean).join(' · ');
  const row = (id, isUnread, name, state, ts, text, tag, onclick) => h('div', { class: `row${isUnread ? ' unread' : ''}`, role: 'button', tabindex: 0, onclick }, avatar(name, state),
    h('div', { class: 'main' }, h('div', { class: 't1' }, h('b', { class: 'cut' }, name), tag, h('span', { class: 'when' }, time(ts))), h('div', { class: 't2' }, h('span', { class: 'cut' }, text), isUnread && h('span', { class: 'dot s-lan', style: 'width:9px;height:9px;background:var(--dot)' }))));
  const rows = S.box === 'in'
    ? S.inbox.filter((m) => hit(m.from_name, m.text, m.note, m.files.map((f) => f.name))).map((m) => row(m.id, !m.read, m.from_name || '알 수 없음', contactOf(m.conn, m.from)?.state, m.ts, preview(m), m.group && h('span', { class: 'tag' }, m.group.name || '그룹'), () => openMessage(m.id)))
    : S.sent.filter((s) => hit(names(s), s.text, s.files.map((f) => f.name))).map((s) => row(s.id, false, names(s), null, s.ts, preview(s), s.to.some((r) => !r.ok) ? viaTag({ ok: false }) : s.to.some((r) => r.via === 'stored') && viaTag({ ok: true, via: 'stored' }), () => openSent(s.id)));
  const seg = (k, label) => h('button', { type: 'button', class: S.box === k ? 'on' : '', onclick: () => { S.box = k; drawMain(); } }, label);
  return {
    actions: S.box === 'in' && unread > 0 && iconBtn('check', '모두 읽음으로 표시', () => invoke('mark_all_read'), { px: 22 }),
    head: searchBox('notes', '사람, 내용, 파일 이름 검색'),
    sub: h('div', { class: 'seg' }, seg('in', `받은 함${unread ? ` ${unread}` : ''}`), seg('out', '보낸 함')),
    fab: ['pen', '새 쪽지', () => openCompose()],
    body: rows.length ? rows : q ? h('div', { class: 'none mu' }, '찾는 쪽지가 없습니다') : S.box === 'in' ? blank('inbox', '받은 쪽지가 없습니다', '앱이 꺼져 있는 동안 온 쪽지는 서버가 보관했다가 앱을 열면 전달합니다.') : blank('out', '보낸 쪽지가 없습니다'),
  };
}

// ---------- groups
function groupsTab() {
  const chat = (g) => {
    const per = new Map();
    for (const m of g.members) if (!m.to.includes('@') && canChat(m.conn)) per.set(connId(m.conn), (per.get(connId(m.conn)) || new Set()).add(m.to.split('/')[0]));
    const best = [...per].sort((a, b) => b[1].size - a[1].size)[0];
    if (!best) return toast('채팅을 할 수 있는 그룹원이 없습니다');
    newChat(openRoom, { conn: best[0], members: [...best[1]], name: g.name });
  };
  const more = (g) => menuSheet(g.name, [['pen', '쪽지 보내기', () => write(g.members.slice())], ['chat', '그룹 채팅 만들기', () => chat(g)], ['users', '편집', () => editGroup(g)],
    ['trash', '삭제', async () => { if (await ask('그룹 삭제', `'${g.name}' 그룹을 삭제합니다. 그룹원은 그대로 남습니다.`, '삭제')) invoke('delete_group', { id: g.id }); }, 'danger']]);
  return {
    fab: ['plus', '새 그룹', () => editGroup()],
    body: S.groups.length || S.departments.length ? [
      S.groups.map((g) => h('div', { class: 'row', role: 'button', tabindex: 0, onclick: () => write(g.members.slice()) }, h('div', { class: 'avatar plain' }, ic('group', 20)),
        h('div', { class: 'main' }, h('div', { class: 't1' }, h('b', { class: 'cut' }, g.name), h('span', { class: 'mu num' }, `${g.members.length}명`)), h('div', { class: 't2' }, h('span', { class: 'cut' }, g.members.map((m) => m.name).join(', ')))),
        iconBtn('more', '더 보기', (e) => { e.stopPropagation(); more(g); }, { px: 20 }))),
      S.departments.length > 0 && [h('div', { class: 'sec' }, '부서'), S.departments.map(deptRow)],
    ] : blank('group', '아직 그룹이 없습니다', '자주 함께 연락하는 사람을 묶어 한 번에 쪽지를 보내거나 그룹 채팅을 시작할 수 있습니다.'),
  };
}
function editGroup(g) {
  const next = (members) => {
    if (!members.length) return;
    const name = h('input', { value: g?.name || '', maxlength: 80, placeholder: '예: 개발팀' });
    dialog(g ? '그룹 편집' : '새 그룹', h('div', { class: 'form' }, h('label', { class: 'f' }, '그룹 이름', name), h('div', { class: 'mu small' }, `${members.length}명: ${members.map((m) => m.name).join(', ')}`)), { ok: g ? '저장' : '만들기', onok: async () => {
      try { await invoke('save_group', { g: { id: g?.id || '', name: name.value, members } }); } catch (e) { toast(errText(e)); return false; }
    } });
    name.focus();
  };
  openPicker(g?.members || [], next, g ? '그룹원' : '새 그룹');
}

// ---------------------------------------------------------------- reading

function fileCard(f) {
  const act = (action) => async () => {
    try {
      const r = await invoke('file_action', { path: f.path, action });
      if (action === 'save' && r) toast(`저장했습니다: ${r}`);
    } catch (e) {
      toast(errText(e));
      // Android 9 and older cannot save to Downloads without a permission: share instead.
      if (action === 'save') invoke('file_action', { path: f.path, action: 'share' }).catch(() => {});
    }
  };
  return h('div', { class: 'file' }, ic('file', 20), h('div', { class: 'main' }, h('div', { class: 'cut' }, f.name), h('div', { class: 'mu small' }, size(f.size))),
    f.path && [iconBtn('pop', '열기', act('open')), iconBtn('share', '공유', act('share')), iconBtn('save', '저장', act('save'))]);
}
const groupInfo = (g) => g && h('details', { class: 'group' }, h('summary', {}, `${g.name ? `${g.name} · ` : ''}함께 받은 사람 ${g.members.length}명`), h('div', { class: 'sel' }, g.members.map((m) => m.name).join(', ')));

async function replyTo(m, all) {
  try {
    const to = await invoke('reply_targets', { id: m.id, all });
    if (!to.length) return toast('답장할 사람을 찾을 수 없습니다');
    openCompose({ to, quote: m });
  } catch (e) { toast(errText(e)); }
}
const noteHead = (m, extra) => {
  const c = contactOf(m.conn, m.from);
  const addr = strangerAddr(m);
  return h('div', { class: 'note-head' }, avatar(m.from_name, c?.state), h('div', { class: 'main' }, h('div', { class: 'cut' }, h('b', {}, m.from_name || '알 수 없음'), ' ', handle(c?.username)),
    addr && h('div', { class: 'mu small sel mono' }, addr), h('div', { class: 'mu small' }, fullTime(m.ts), extra)), connTag(m.conn));
};

function openMessage(id) {
  const m = S.inbox.find((x) => x.id === id);
  if (!m) return;
  if (!m.read) invoke('mark_read', { id });
  const del = async () => {
    if (!await ask('쪽지 지우기', m.files.length ? '쪽지와 받은 첨부파일을 지웁니다.' : '쪽지를 지웁니다.', '지우기')) return;
    await invoke('delete_message', { kind: 'inbox', id });
    closeLayer(L);
  };
  const el = page('받은 쪽지', iconBtn('trash', '지우기', del, { px: 20 }));
  el.append(h('div', { class: 'scroll' }, h('div', { class: 'pad' }, noteHead(m), groupInfo(m.group), m.note && h('div', { class: 'warn' }, m.note),
    m.text && h('div', { class: 'body sel' }, linkify(m.text)), h('div', { class: 'files' }, m.files.map(fileCard)))));
  if (m.from) el.append(h('div', { class: 'actions' }, m.group?.members.length > 1 && btn('전체 답장', () => replyTo(m, true)), btn('답장', () => replyTo(m, false), 'primary')));
  const L = pushLayer(el);
}

function openSent(id) {
  const s = S.sent.find((x) => x.id === id);
  if (!s) return;
  const del = async () => {
    if (!await ask('기록 지우기', '보낸 기록만 지웁니다. 받은 사람의 쪽지는 그대로입니다.', '지우기')) return;
    await invoke('delete_message', { kind: 'sent', id });
    closeLayer(L);
  };
  const el = page('보낸 쪽지', iconBtn('trash', '지우기', del, { px: 20 }));
  el.append(h('div', { class: 'scroll' }, h('div', { class: 'pad' }, h('div', { class: 'mu small' }, fullTime(s.ts)),
    h('div', { class: 'results' }, s.to.map((r) => h('div', {}, viaTag(r), h('b', {}, r.name), h('span', { class: 'mu small' }, r.ok ? (r.via === 'stored' ? '접속하면 전달' : '') + (r.error ? ` ${r.error}` : '') : r.error)))),
    s.text && h('div', { class: 'body sel' }, linkify(s.text)), h('div', { class: 'files' }, s.files.map(fileCard)))),
  h('div', { class: 'actions' }, btn('다시 쓰기', () => openCompose({ to: s.to.map((r) => ({ conn: r.conn, to: r.to, name: r.name })), text: s.text }))));
  const L = pushLayer(el);
}

/** A note that came while the app is open; more of them queue up behind it. */
function showPopup(m) {
  S.popups.push(m);
  const open = layers.find((L) => L.popup);
  if (open) return open.refresh();
  const box = h('div', { class: 'sheet', role: 'dialog', 'aria-label': '새 쪽지' });
  let L;
  const next = (f) => async () => {
    const cur = S.popups.shift();
    if (S.popups.length) return draw();
    await closeLayer(L);
    f?.(cur);
  };
  const read = (f) => next((cur) => { invoke('mark_read', { id: cur.id }); f?.(cur); });
  const draw = () => {
    const cur = S.popups[0];
    put(box, h('div', { class: 'content form' }, noteHead(cur, S.popups.length > 1 && ` · 쪽지 ${S.popups.length - 1}개 더`), groupInfo(cur.group), cur.note && h('div', { class: 'warn' }, cur.note),
      cur.text && h('div', { class: 'body sel' }, linkify(cur.text)), cur.files.length > 0 && h('div', { class: 'mu small' }, `첨부파일 ${cur.files.length}개`)),
    h('div', { class: 'btns' }, btn('닫기', read()), cur.files.length > 0 && btn('열기', next((c) => openMessage(c.id))), cur.from && btn('답장', read((c) => replyTo(c, false)), 'primary')));
  };
  draw();
  L = pushLayer(h('div', { class: 'layer modal' }, box), { popup: true, refresh: draw, onClose: () => { S.popups = []; } });
}

let bannerTimer = 0;
function showBanner(p) {
  const b = document.getElementById('banner');
  clearTimeout(bannerTimer);
  const hide = () => { const x = b.firstChild; if (!x || still.matches) return put(b); x.classList.add('out'); bannerTimer = setTimeout(() => put(b), 200); };
  put(b, h('div', { role: 'button', tabindex: 0, onclick: () => { hide(); openRoom(p.conn, p.room); } }, avatar(p.from), h('div', { class: 'main' }, h('b', { class: 'cut', style: 'display:block' }, p.title ? `${p.from} · ${p.title}` : p.from), h('div', { class: 'cut mu' }, p.text))));
  bannerTimer = setTimeout(hide, 4500);
}

// ---------------------------------------------------------------- files

/** Attachment limits for recipients: the tightest of the connections they go through. */
function fileLimits(to) {
  const ids = [...new Set(to.map((t) => connId(t.conn)))];
  const list = (ids.length ? ids.map(connOf) : conns().slice(0, 1)).filter(Boolean);
  if (!list.length) return { maxFiles: 0, maxSize: 0 };
  return { maxFiles: Math.min(...list.map((c) => c.policy?.relay_max_files ?? 0)), maxSize: Math.min(...list.map((c) => c.policy?.relay_max_file_size ?? 0)) };
}
/** Copies a picked file into the app (the webview only has it as a Blob). */
async function stageFile(file, entry, redraw) {
  const CH = 1024 * 1024;
  entry.token = await invoke('stage_open', { name: file.name });
  for (let off = 0; off < file.size; off += CH) {
    if (entry.removed) return;
    await invoke('stage_write', { token: entry.token, data: await blobB64(file.slice(off, off + CH)) });
    entry.done = Math.min(off + CH, file.size);
    redraw();
  }
  entry.ready = true;
  redraw();
}
/** The system's file picker. The input stays in the page: iOS drops detached ones. */
const pickFiles = () => new Promise((resolve) => {
  const i = h('input', { type: 'file', multiple: true, style: 'display:none', onchange: () => { resolve([...i.files]); i.remove(); }, oncancel: () => { resolve([]); i.remove(); } });
  document.body.append(i);
  i.click();
});

// ---------------------------------------------------------------- writing

const quoteText = (m) => ['----- 원본 쪽지 -----', `보낸 사람: ${m.from_name} (${fullTime(m.ts)})`, ...m.text.split('\n').map((l) => `> ${l}`)].join('\n');

/** `files`: already staged ({token, name, size}), e.g. shared from another app. */
function openCompose(init = {}) {
  const tail = [S.settings.signature, init.quote && quoteText(init.quote)].filter(Boolean).join('\n\n');
  const initial = init.text != null ? init.text : tail ? `\n\n${tail}` : '';
  const c = { to: (init.to || []).slice(), text: initial, files: (init.files || []).map((f) => ({ ...f, done: f.size, ready: true })), reveal: false, sending: false, progress: null, results: null, job: newId() };
  let L;
  const text = h('textarea', { onpaste: (e) => onPaste(e, (l) => addFiles(l)), class: 'compose-text', placeholder: '내용을 입력하세요', 'aria-label': '내용', value: c.text, oninput: (e) => { c.text = e.target.value; drawBar(); } });
  const sendBtn = textBtn('보내기', () => send());
  const toRow = h('div', { class: 'to' });
  const filesEl = h('div', { class: 'files', style: 'padding:0 14px' });
  const extra = h('div', {});

  const drawBar = () => { sendBtn.disabled = c.sending || !c.to.length || (!c.text.trim() && !c.files.length) || c.files.some((f) => !f.ready || f.error); };
  const drawTo = () => put(toRow, c.to.map((t, i) => h('span', { class: 'chip' }, h('span', { class: 'cut' }, multi() && connOf(t.conn) ? `${t.name} · ${connOf(t.conn).label}` : t.name),
    h('button', { type: 'button', 'aria-label': `${t.name} 빼기`, onclick: () => { c.to.splice(i, 1); drawAll(); } }, ic('x', 14)))), h('button', { type: 'button', class: 'chip', onclick: pickTo }, ic('plus', 16), '받는 사람'));
  const pickTo = () => openPicker(c.to, (sel) => { c.to = sel; drawAll(); requestAnimationFrame(() => text.focus()); });
  const drawFiles = () => put(filesEl, c.files.map((f) => h('div', { class: 'file' }, ic('file', 20), h('div', { class: 'main' }, h('div', { class: 'cut' }, f.name), f.error ? h('div', { class: 'err' }, f.error) : f.ready ? h('div', { class: 'mu small' }, size(f.size)) : h('progress', { max: f.size || 1, value: f.done || 0 })),
    iconBtn('x', `${f.name} 빼기`, () => { f.removed = true; if (f.token) invoke('stage_drop', { token: f.token }); c.files = c.files.filter((x) => x !== f); drawAll(); }))));
  const drawExtra = () => {
    const { maxFiles, maxSize } = fileLimits(c.to);
    put(extra,
      c.to.length > 1 && h('label', { class: 'switch', style: 'padding:12px 16px' }, h('span', {}, '받는 사람끼리 서로 보이기', h('div', { class: 'mu small' }, '전체 답장을 할 수 있습니다')), h('input', { type: 'checkbox', checked: c.reveal, onchange: (e) => { c.reveal = e.target.checked; } })),
      h('div', { class: 'mu small', style: 'padding:6px 16px' }, maxFiles ? `첨부파일 최대 ${maxFiles}개 · 파일당 ${size(maxSize)}` : '이 서버는 첨부파일을 받지 않습니다'),
      c.progress && h('div', { class: 'progress' }, c.progress.label, c.progress.total ? h('progress', { max: c.progress.total, value: c.progress.done }) : h('progress', {})),
      c.results && h('div', { class: 'pad' }, h('div', { class: 'warn' }, h('b', {}, c.results.ok ? '일부에게 보내지 못했습니다' : '보내지 못했습니다'), h('div', { class: 'results' }, c.results.to.filter((r) => !r.ok || r.error).map((r) => h('div', {}, h('b', {}, r.name), h('span', {}, r.error)))))));
  };
  const drawAll = () => { drawTo(); drawFiles(); drawExtra(); drawBar(); };
  const addFiles = (list) => {
    const { maxFiles, maxSize } = fileLimits(c.to);
    if (!list.length) return;
    if (!maxFiles) return toast('이 서버는 첨부파일을 받지 않습니다');
    if (c.files.length + list.length > maxFiles) return toast(`첨부파일은 ${maxFiles}개까지 보낼 수 있습니다`);
    for (const file of list) {
      const entry = { name: file.name, size: file.size, done: 0 };
      if (maxSize && file.size > maxSize) entry.error = `파일당 ${size(maxSize)}까지 보낼 수 있습니다`;
      c.files.push(entry);
      if (!entry.error) stageFile(file, entry, () => { drawFiles(); drawBar(); }).catch((e) => { entry.error = errText(e); drawFiles(); drawBar(); });
    }
    drawFiles();
    drawBar();
  };
  const send = async () => {
    if (!c.to.some((t) => connOf(t.conn)?.state === 'online')) return toast('서버에 연결되어 있지 않습니다');
    c.sending = true;
    c.results = null;
    c.progress = { label: '보내는 중…', done: 0, total: 0 };
    drawBar(); drawExtra();
    try {
      const to = c.to.map((t) => ({ conn: t.conn || '', to: t.to, name: t.name || '' }));
      const r = await invoke('send', { msg: { job: c.job, to, text: c.text, files: c.files.map((f) => f.token), reveal: c.reveal } });
      c.progress = null;
      if (r.to.every((x) => x.ok && !x.error)) {
        c.files = []; // sent and cleaned up: nothing to drop
        await closeLayer(L);
        toast(r.to.every((x) => x.via === 'stored') ? '보냈습니다. 상대가 접속하면 전달됩니다' : '보냈습니다');
        return;
      }
      c.results = r;
      // Successful recipients are done; the failed ones stay for another try.
      c.to = c.to.filter((t) => !r.to.find((x) => rkey(x) === rkey(t) && x.ok));
    } catch (e) {
      c.progress = null;
      toast(errText(e));
    }
    c.sending = false;
    c.job = newId();
    drawAll();
  };

  const el = page('쪽지 쓰기', [iconBtn('clip', '파일 첨부', async () => addFiles(await pickFiles()), { px: 21 }), sendBtn]);
  el.append(toRow, h('div', { class: 'scroll', style: 'display:flex;flex-direction:column;padding-bottom:calc(var(--bottom) + 8px)' }, text, filesEl, extra));
  L = pushLayer(el, {
    progress: (p) => {
      if (p.job !== c.job || !c.progress) return;
      c.progress = { label: `올리는 중 ${size(p.done)} / ${size(p.total)}`, done: p.done, total: p.total };
      drawExtra();
    },
    onClose: () => { for (const f of c.files) { f.removed = true; if (f.token) invoke('stage_drop', { token: f.token }); } },
  });
  drawAll();
  if (c.to.length) requestAnimationFrame(() => { text.focus(); text.setSelectionRange(0, 0); });
  else pickTo();
}

/** Multi-select of people, single devices, groups, departments and typed addresses. */
function openPicker(current, done, title = '받는 사람') {
  const sel = current.slice();
  let q = '';
  const list = h('div', { class: 'scroll' });
  const has = (t) => sel.some((s) => rkey(s) === rkey(t));
  const add = (t) => {
    // A whole account and one of its devices would be the same person twice.
    const acc = t.to.includes('@') ? null : t.to.split('/')[0];
    for (let j = sel.length - 1; j >= 0 && acc; j--) {
      if (connId(sel[j].conn) !== connId(t.conn) || sel[j].to.includes('@')) continue;
      if (sel[j].to.split('/')[0] === acc && (t.to === acc || sel[j].to === acc)) sel.splice(j, 1);
    }
    if (!has(t)) sel.push(t);
  };
  const remove = (t) => { const i = sel.findIndex((s) => rkey(s) === rkey(t)); if (i >= 0) sel.splice(i, 1); };
  const toggle = (ts) => { const all = ts.every(has); ts.forEach(all ? remove : add); draw(); };
  const row = (ts, face, name, sub, extra, cls = '') => h('label', { class: `row ${cls}` }, h('input', { type: 'checkbox', checked: ts.length > 0 && ts.every(has), onchange: () => toggle(ts) }), face,
    h('div', { class: 'main' }, h('div', { class: 't1' }, name), sub && h('div', { class: 't2' }, h('span', { class: 'cut' }, sub))), extra);
  const draw = () => {
    ok.textContent = sel.length ? `확인 (${sel.length})` : '확인';
    const people = S.contacts.filter((c) => !c.me && c.devices.length && matches(c, q));
    const mine = S.contacts.filter((c) => c.me).flatMap((c) => c.devices.map((d) => ({ d, t: { conn: c.conn, to: `${c.account}/${d.id}`, name: d.host || d.name || '내 기기' } }))).filter((x) => !q || x.t.name.toLowerCase().includes(q.toLowerCase()));
    const groups = S.groups.filter((g) => !q || g.name.toLowerCase().includes(q.toLowerCase()));
    const depts = S.departments.filter((d) => deptMatches(d, q));
    const inDept = (d) => S.contacts.filter((c) => !c.me && c.conn === d.conn && (c.departments || []).includes(d.id)).map(dest);
    const top = list.scrollTop;
    put(list,
      // Addresses picked earlier are not in the contacts; keep them in view.
      sel.filter((t) => t.to.includes('@')).map((t) => row([t], null, h('b', { class: 'cut' }, t.name), t.to)),
      searchRows(q, (t) => { add(t); draw(); }),
      groups.length + depts.length > 0 && [h('div', { class: 'sec' }, '그룹과 부서'), groups.map((g) => row(g.members, h('div', { class: 'avatar plain' }, ic('group', 19)), h('b', { class: 'cut' }, g.name), `그룹 · ${g.members.length}명`)),
        depts.map((d) => row(inDept(d), h('div', { class: 'avatar plain' }, ic('users', 19)), h('b', { class: 'cut' }, d.name || d.id), `부서${d.members ? ` · ${d.members}명` : ''}`))],
      people.length > 0 && [h('div', { class: 'sec' }, '사용자'), people.length > 100 && h('div', { class: 'none mu' }, `${people.length}명 중 100명입니다. 이름으로 검색하세요`), people.slice(0, 100).map((c) => {
        const key = `${c.conn}|${c.account}`;
        const open = opened.has(key);
        return [row([dest(c)], avatar(c.name, c.state), [h('b', { class: 'cut' }, c.name), handle(c.username), connTag(c.conn)], STATE[c.state] + (c.devices.length > 1 ? ` · 기기 ${c.devices.length}대` : ''),
          c.devices.length > 1 && iconBtn('right', '기기 고르기', (e) => { e.preventDefault(); open ? opened.delete(key) : opened.add(key); draw(); }, { px: 20, class: `fold${open ? ' open' : ''}` })),
        open && c.devices.map((d) => row([{ conn: c.conn, to: `${c.account}/${d.id}`, name: `${c.name} (${d.name || d.host || '기기'})` }], dot(d.state), h('span', { class: 'cut' }, d.host || d.name || '기기'), null, null, 'sub'))];
      })],
      mine.length > 0 && [h('div', { class: 'sec' }, '내 기기'), mine.map(({ d, t }) => row([t], avatar(t.name, d.state), h('b', { class: 'cut' }, t.name), STATE[d.state]))],
      !people.length && !mine.length && !q && h('div', { class: 'none mu' }, '연락처가 없습니다'));
    list.scrollTop = top;
  };
  const ok = textBtn('확인', async () => { await popLayer(); done(sel); });
  const el = page(title, ok);
  el.append(h('div', { class: 'search', style: 'padding-top:10px' }, h('span', { style: 'position:absolute;top:8px;left:0' }, ic('search', 17)), h('input', { type: 'search', placeholder: '이름, 그룹, 부서 또는 주소', 'aria-label': '검색', ...plainInput, oninput: (e) => { q = e.target.value.trim(); draw(); } })), list);
  pushLayer(el, { refresh: draw });
  draw();
}

// ---------------------------------------------------------------- shared from another app, tapped notifications

let launching = false;
async function takeLaunch() {
  if (launching || S.screen !== 'main') return;
  launching = true;
  try {
    const v = await invoke('take_launch');
    if (v.open?.kind === 'chat') {
      const c = conns().find((x) => x.tenancy === v.open.tenancy) || conns()[0];
      // The room may be new: it comes with the connection.
      for (let i = 0; i < 20 && !Chat.room(c?.id, v.open.room); i++) { await new Promise((f) => setTimeout(f, 400)); await Chat.load(); }
      if (Chat.room(c?.id, v.open.room)) openRoom(c.id, v.open.room);
    } else if (v.open) { S.tab = 'notes'; S.box = 'in'; drawMain(); }
    if (v.failed) toast(`공유한 파일 ${v.failed}개를 읽을 수 없습니다`);
    if (v.files?.length || v.text) shareTo(v.files || [], v.text || '');
  } catch (e) { toast(errText(e)); }
  launching = false;
}
/** Where to send what was shared: a chat room, or a note to someone. */
function shareTo(files, text) {
  let sent = false;
  const what = files.length ? files.length === 1 ? files[0].name : `${files[0].name} 외 ${files.length - 1}개` : text;
  const rooms = Chat.listed().filter((r) => Chat.conn(r.conn)?.chat);
  const el = page('보낼 곳', null);
  const go = (f) => async () => { sent = true; await closeLayer(L); f(); };
  const refs = files.map((f) => ({ ref: f.token, name: f.name, size: f.size }));
  el.append(h('div', { class: 'scroll' },
    h('div', { class: 'pad', style: 'padding-bottom:0' }, h('div', { class: 'file' }, ic(files.length ? 'file' : 'copy', 20), h('div', { class: 'main' }, h('div', { class: 'cut' }, what), files.length > 0 && h('div', { class: 'mu small' }, size(files.reduce((n, f) => n + f.size, 0)))))),
    h('div', { class: 'sec' }, '쪽지'), plainRow('pen', '쪽지로 보내기', '받는 사람을 고릅니다', go(() => openCompose({ files, text: text || null }))),
    Chat.usable().length > 0 && [h('div', { class: 'sec' }, '채팅'), plainRow('plus', '새 채팅', '', go(() => newChat((c, r) => openRoom(c, r, refs, text)))), rooms.map((r) => roomRow(r, { onclick: go(() => openRoom(r.conn, r.id, refs, text)) }))]));
  const L = pushLayer(el, { onClose: () => { if (!sent) for (const f of files) invoke('stage_drop', { token: f.token }); } });
}

// ---------------------------------------------------------------- settings

const CONN = { online: '연결됨', connecting: '연결 중', paused: '대기', error: '연결 안 됨', off: '꺼짐', pending: '승인 대기', fatal: '로그인 실패' };
const HOLD_NOTE = {
  allow: '앱이 꺼져 있는 동안 온 쪽지를 서버가 보관했다가 앱을 열면 전달합니다.',
  device_off: '앱이 꺼져 있으면 이 휴대폰으로는 쪽지를 받을 수 없습니다. 내 다른 기기는 그대로입니다.',
  all_off: '내 기기가 꺼져 있으면 쪽지를 받을 수 없습니다.',
};
const seg = (options, value, onpick) => h('div', { class: 'seg', role: 'radiogroup' }, options.map(([v, label]) => h('button', { type: 'button', role: 'radio', 'aria-checked': String(v === value), class: v === value ? 'on' : '', onclick: () => v !== value && onpick(v) }, label)));

/** One relay connection: where it is, how it is doing, and its own settings. */
function connCard(r) {
  const pol = r.policy || {};
  const remove = async () => {
    const last = conns().length === 1;
    if (!await ask(last ? '서버에서 나가기' : '연결 지우기', last ? '다시 연결하기 전까지 앱을 쓸 수 없습니다. 받은 쪽지는 이 휴대폰에 남고, 채팅은 다시 연결하면 돌아옵니다.' : `'${r.label}'의 연락처와 채팅이 이 휴대폰에서 사라집니다. 받은 쪽지는 남습니다.`, last ? '나가기' : '지우기')) return;
    await invoke('unlink', { conn: r.id });
    await closeAllLayers();
    await boot();
  };
  return h('div', { class: 'card' },
    h('div', { style: 'display:flex;align-items:center;gap:10px' }, dot({ online: 'online', pending: 'dnd', connecting: 'hold', paused: 'hold' }[r.state] || 'off'), h('h2', { class: 'cut', style: 'flex:1' }, r.label), h('span', { class: 'mu small' }, CONN[r.state] || r.state)),
    r.message && h('div', { class: 'warn' }, r.message),
    kv([['서버', `${r.server_name || '-'} · ${r.url}`], r.username && ['계정', `@${r.username}`], ['암호화', { plain: '없음', tls: 'TLS', e2ee: '종단간 암호화' }[pol.encryption] || '-']]),
    r.state === 'online' && h('div', { style: 'display:flex;align-items:center;gap:10px' }, h('div', { style: 'flex:1;min-width:0' }, h('div', { class: 'mu small' }, '계정 이름 (채팅과 사용자 목록)'), h('b', { class: 'cut', style: 'display:block' }, r.display || r.username || '-')), btn('바꾸기', () => accountName(r.id, r.display), 'small')),
    r.hold != null && [h('div', { class: 'mu small' }, '꺼져 있을 때 온 쪽지'), seg([['allow', '받기'], ['device_off', '이 기기 끄기'], ['all_off', '모두 끄기']], r.hold, (mode) => invoke('hold', { conn: r.id, mode }).catch((e) => toast(errText(e)))), h('div', { class: 'mu small' }, HOLD_NOTE[r.hold])],
    h('details', {}, h('summary', { class: 'mu small' }, '자세히'), kv([
      ['조직', r.tenancy ? `${r.tenancy_name || r.tenancy} (${r.tenancy})` : '확인 전'], r.address && ['내 주소', h('span', { class: 'mono' }, r.address)],
      ['쪽지 보관', `본문 ${pol.retention_hours?.text ?? '-'}시간 · 첨부 ${pol.retention_hours?.files ?? '-'}시간`], pol.chat && ['채팅 보관', pol.chat.text_days ? `${pol.chat.text_days}일` : '계속'],
      ['푸시 알림', r.push?.length ? '서버에서 사용 중' : '사용 안 함'], r.my_key && ['내 키 지문', h('span', { class: 'mono' }, fp(r.my_key))], r.fingerprint && ['인증서', h('span', { class: 'mono' }, fp(r.fingerprint))], ['서버 버전', r.server_version || '-'], ['기기 ID', h('span', { class: 'mono' }, S.relay.device)]])),
    h('div', { class: 'btns' }, btn('다시 연결', () => { invoke('reconnect', { conn: r.id }); toast('다시 연결하는 중입니다'); }, 'small'), btn(conns().length === 1 ? '나가기' : '연결 지우기', remove, 'small danger')));
}

function openSettings() {
  const scroll = h('div', { class: 'scroll' });
  const save = async (patch) => {
    try { S.settings = await invoke('set_settings', { s: { ...S.settings, ...patch } }); } catch (e) { toast(errText(e)); }
    draw();
    drawMain();
  };
  function draw() {
    const s = S.settings;
    const changed = conns().flatMap((c) => (c.key_changed || []).map((k) => ({ ...k, conn: c.id })));
    const top = scroll.scrollTop;
    put(scroll, h('div', { class: 'pad' },
      h('div', { class: 'card', role: 'button', tabindex: 0, onclick: openProfile, style: 'flex-direction:row;align-items:center' }, avatar(s.name, { online: 'online', dnd: 'dnd', offline: 'off' }[s.status]), h('div', { style: 'flex:1;min-width:0' }, h('b', { class: 'cut', style: 'display:block' }, s.name), h('div', { class: 'mu small' }, '이름, 서명, 받기 한도')), ic('right', 20)),
      changed.length > 0 && h('div', { class: 'card' }, h('h2', {}, '보안 키가 바뀐 기기'), h('div', { class: 'mu small' }, '앱을 다시 설치했거나 기기를 바꾼 경우입니다. 상대에게 지문을 직접 확인하세요. 그 전까지 이 기기로는 암호화해 보내지 않습니다.'),
        changed.map((k) => h('div', {}, k.name, h('div', { class: 'mono sel mu' }, fp(k.fingerprint)))), btn('확인했습니다', () => invoke('accept_keys'))),
      h('div', { class: 'card' }, h('h2', {}, '내 상태'), seg([['online', '온라인'], ['dnd', '방해금지'], ['offline', '숨김']], s.status, (v) => save({ status: v })),
        h('div', { class: 'mu small' }, { online: '새 쪽지와 채팅을 바로 알려 줍니다.', dnd: '알림 없이 받고, 다른 사람에게 방해금지로 보입니다.', offline: '접속 중으로 보이지 않습니다. 쪽지와 채팅은 받습니다.' }[s.status]),
        h('label', { class: 'switch' }, h('span', {}, '앱을 쓰는 중에 새 소식 띄우기'), h('input', { type: 'checkbox', checked: s.popup, onchange: (e) => save({ popup: e.target.checked }) }))),
      h('div', { class: 'card' }, h('h2', {}, '사용자를 누르면'), seg([['note', '쪽지 쓰기'], ['chat', '채팅 열기']], s.tap || 'note', (v) => save({ tap: v }))),
      h('div', { class: 'card' }, h('h2', {}, '채팅'), h('label', { class: 'switch' }, h('span', {}, '링크 미리보기 보내기', h('div', { class: 'mu small' }, '보낸 링크의 제목과 그림을 이 휴대폰이 가져와 메시지에 붙입니다')), h('input', { type: 'checkbox', checked: s.link_preview !== false, onchange: (e) => save({ link_preview: e.target.checked }) }))),
      h('div', { class: 'card' }, h('h2', {}, '화면 테마'), seg(Theme.MODES, Theme.now.mode, (mode) => { Theme.set(mode); draw(); }),
        h('div', { class: 'mu small' }, { system: '휴대폰의 밝은 화면, 어두운 화면 설정을 따릅니다. 어두울 때는 OLED 블랙입니다.', light: '항상 밝게 봅니다.', dark: '항상 어둡게 봅니다.', oled: '배경을 완전한 검은색으로 합니다. OLED 화면은 검은 부분의 전기를 쓰지 않습니다.' }[Theme.now.mode])),
      h('div', { class: 'card' }, h('h2', {}, '첫 화면'), seg(TABS.map(([id, , label]) => [id, label]), s.start_tab || 'people', (v) => save({ start_tab: v })),
        h('div', { class: 'mu small' }, '앱을 새로 열면 이 화면부터 보입니다.')),
      conns().map(connCard),
      btn('서버 추가', async () => { await closeAllLayers(); S.adding = true; route(); }),
      h('div', { class: 'version' }, `PopupMessenger ${S.version} · ${S.platform}`)));
    scroll.scrollTop = top;
  }
  const el = page('설정', null);
  el.append(scroll);
  draw();
  pushLayer(el, { refresh: draw });
}

function openProfile() {
  const s = { ...S.settings };
  const field = (label, input) => h('label', { class: 'f' }, label, input);
  const save = async () => {
    try {
      S.settings = await invoke('set_settings', { s: { ...s, max_files: Number(s.max_files) || 0, max_file_mb: Number(s.max_file_mb) || 1 } });
      await popLayer();
      refreshLayers();
      drawMain();
      toast('저장했습니다');
    } catch (e) { toast(errText(e)); }
  };
  const el = page('내 정보', textBtn('저장', save));
  el.append(h('div', { class: 'scroll' }, h('div', { class: 'pad' },
    h('div', { class: 'card' }, field('표시 이름', h('input', { value: s.name, maxlength: 40, oninput: (e) => { s.name = e.target.value; } })), field('서명 (새 쪽지와 답장 끝에 붙습니다)', h('textarea', { rows: 4, value: s.signature, oninput: (e) => { s.signature = e.target.value; } }))),
    h('div', { class: 'card' }, h('h2', {}, '받기 한도'), h('div', { class: 'mu small' }, '이보다 큰 첨부파일은 보내는 쪽에서 거절됩니다.'),
      field('쪽지 하나의 첨부파일 수', h('input', { type: 'number', inputmode: 'numeric', min: 0, max: 1000, value: s.max_files, oninput: (e) => { s.max_files = e.target.value; } })),
      field('파일 하나의 크기 (MB)', h('input', { type: 'number', inputmode: 'numeric', min: 1, value: s.max_file_mb, oninput: (e) => { s.max_file_mb = e.target.value; } }))))));
  pushLayer(el);
}

// ---------------------------------------------------------------- start

const ChatHost = {
  touch: true,
  haptic: () => invoke('haptic'),
  dialog, toast,
  contacts: (conn) => S.contacts.filter((c) => c.conn === conn),
  viewing: (conn, room) => invoke('chat_viewing', { conn, room }),
  dropFile: (f) => invoke('stage_drop', { token: f.ref }),
  panel: (el) => { const L = pushLayer(h('div', { class: 'layer' }, el)); return () => closeLayer(L); },
  still: async (f) => {
    if (!f.file) return null;
    const url = URL.createObjectURL(f.file);
    try { return await videoStill(url); } finally { URL.revokeObjectURL(url); }
  },
  pickFiles: async () => ChatHost.takeFiles(await pickFiles()),
  takeFiles: async (files) => {
    const out = [];
    for (const file of files) {
      const e = { name: file.name, size: file.size };
      if (file.size > 5e6) toast(`${file.name} 준비하는 중…`);
      try { await stageFile(file, e, () => {}); out.push({ ref: e.token, name: file.name, size: file.size, file }); } catch (x) { toast(errText(x)); }
    }
    return out;
  },
};

async function boot() {
  const b = await invoke('boot');
  // Only when the app starts: joining another server comes here too.
  if (!S.version && TABS.some((t) => t[0] === b.settings.start_tab)) S.tab = b.settings.start_tab;
  Object.assign(S, { settings: b.settings, relay: b.relay, version: b.version, platform: b.platform });
  await Promise.all([loadMessages(), loadContacts(), Chat.load()]);
  route();
  takeLaunch();
}

function refreshLayers() { for (const L of layers) L.refresh?.(); }
let queued = false;
function redraw() {
  if (queued) return;
  queued = true;
  requestAnimationFrame(() => {
    queued = false;
    if (S.screen === 'main') drawMain();
    refreshLayers();
  });
}
let busy = false;
let again = false;
async function reloadChats() {
  if (busy) { again = true; return; }
  busy = true;
  do {
    again = false;
    await Chat.load();
    const now = shown && Chat.room(shown.view.conn, shown.view.id);
    if (shown && Chat.status.length && (!now || (now.hidden && !shown.fresh))) await closeLayer(shown.layer);
    else if (now && !now.hidden) shown.fresh = false;
    await shown?.view.refresh();
    redraw();
  } while (again);
  busy = false;
}

const visible = () => document.visibilityState === 'visible';
document.addEventListener('visibilitychange', () => invoke('foreground', { on: visible() }));

listen('relay', async () => {
  const was = S.relay.state;
  await loadRelay();
  if (S.screen === 'setup' && (!S.relay.linked || S.adding)) return; // do not disturb typing
  if (S.relay.state === 'online' && was !== 'online') await loadContacts();
  await reloadChats();
  const before = S.screen;
  route();
  refreshLayers();
  if (before !== 'main' && S.screen === 'main') takeLaunch();
});
listen('contacts', async () => {
  if (!S.relay.linked) return;
  await loadContacts();
  redraw();
});
listen('messages', async () => { await loadMessages(); redraw(); });
listen('chat', reloadChats);
listen('chat-incoming', ({ payload }) => { if (visible() && S.screen === 'main') showBanner(payload); });
listen('message', async (e) => {
  await loadMessages();
  redraw();
  const m = S.inbox.find((x) => x.id === e.payload.message.id) || e.payload.message;
  if (e.payload.popup && visible() && S.screen === 'main') showPopup(m);
});
listen('progress', (e) => { for (const L of layers) L.progress?.(e.payload); });

invoke('foreground', { on: visible() });
invoke('insets');
Theme.watch(({ mode, dark }) => invoke('appearance', { mode: mode === 'system' ? mode : dark ? 'dark' : 'light', dark })?.catch?.(() => {}));
boot().catch((e) => { put($app, h('div', { class: 'pad' }, h('div', { class: 'err' }, errText(e)))); });
