'use strict';
// Chat rooms, shared by the desktop and mobile pages. The page provides `ChatHost`:
//   contacts(conn)      people of a connection: [{account, name, username, state, me}]
//   dialog(title, body, {ok, danger, onok, cancel, wide})  a sheet with buttons; returns close()
//   toast(text), pickFiles(limits) -> [{ref, name, size}], dropFile(f)
//   viewing(conn, room) tells the app what is on screen (no notifications for it)
//   touch               a phone: long press instead of hover, Enter makes a new line
const Chat = {
  rooms: [],
  status: [],
  async load() {
    [Chat.rooms, Chat.status] = await Promise.all([invoke('chat_rooms'), invoke('chat_status')]);
  },
  room: (conn, id) => Chat.rooms.find((r) => r.conn === conn && r.id === id),
  unread: () => Chat.rooms.reduce((n, r) => n + (r.muted ? 0 : r.unread), 0),
  conn: (id) => Chat.status.find((c) => c.id === id),
  usable: () => Chat.status.filter((c) => c.chat),
};

const others = (r) => r.members.filter((m) => m.account !== r.me);
const memberName = (m) => m.name || m.username || '이름 없음';
function roomTitle(r) {
  if (r.name) return r.name;
  const o = others(r);
  if (o.length) return o.map(memberName).join(', ');
  return r.kind === 'direct' && r.last?.from && r.last.from !== r.me ? r.last.from_name : r.kind === 'direct' ? '나와의 채팅' : '빈 채팅방';
}
function roomState(r) {
  const o = others(r);
  return r.kind === 'direct' && o.length === 1 ? ChatHost.contacts(r.conn).find((c) => c.account === o[0].account)?.state || 'off' : null;
}
const roomAvatar = (r, extra) => {
  if (r.kind !== 'group') return avatar(roomTitle(r), roomState(r), extra);
  const a = avatar(roomTitle(r), null, extra);
  put(a, ic('users', 16));
  return a;
};
function sysText(m) {
  const who = m.names.join(', ');
  return { create: `${m.from_name}님이 ${who}님과 채팅방을 만들었습니다`, invite: `${m.from_name}님이 ${who}님을 초대했습니다`,
    leave: `${m.from_name}님이 나갔습니다`, rename: `${m.from_name}님이 채팅방 이름을 바꿨습니다` }[m.sys] || '';
}
function brief(m) {
  if (!m) return '';
  if (m.kind === 'sys') return sysText(m);
  if (m.deleted) return '삭제된 메시지입니다';
  if (m.locked) return '암호화된 메시지';
  return m.text.replace(/\s+/g, ' ').trim() || m.files.map((f) => f.name).join(', ');
}

/** One line of the room list. */
function roomRow(r, { on, onclick, ondblclick }) {
  const last = r.last;
  const mine = last && last.kind === 'msg' && last.from === r.me;
  return h('div', { class: `row roomrow${on ? ' on' : ''}${r.unread ? ' unread' : ''}`, role: 'button', tabindex: 0, onclick, ondblclick,
    onkeydown: (e) => { if (e.key === 'Enter') onclick(); } },
  roomAvatar(r),
  h('div', { class: 'main' },
    h('div', { class: 't1' }, h('b', { class: 'cut' }, roomTitle(r)), r.kind === 'group' && h('span', { class: 'mu num' }, r.members.length),
      r.muted && h('span', { class: 'mu', title: '알림 꺼짐' }, ic('mute', 13)), h('span', { class: 'when' }, time(r.ts))),
    h('div', { class: 't2' }, h('span', { class: 'cut' }, last ? (mine ? '나: ' : r.kind === 'group' && last.kind === 'msg' ? `${last.from_name}: ` : '') + brief(last) : '아직 메시지가 없습니다'),
      count(r.unread, r.muted))));
}

const PICTURE = /\.(png|jpe?g|gif|webp)$/i;
// Double-clicking a program someone sent must not run it: these are saved instead.
const PROGRAM = /\.(exe|msi|bat|cmd|com|scr|ps1|vbs|js|jse|wsf|hta|lnk|reg|jar|app|command|pkg|dmg|sh|desktop|appimage|deb|rpm)$/i;
const pictures = new Map(); // "message/index" -> data URL
const drafts = new Map(); // "conn/room" -> unsent text

/** A chat room. Returns {el, close, focus, drop}. */
function chatRoom(conn, id, { left, right = [] } = {}) {
  const key = `${conn}/${id}`;
  let room = Chat.room(conn, id);
  let msgs = [];
  let more = false;
  let loaded = false;
  let pending = []; // being sent, or failed
  let files = [];
  let ref = null; // the message being answered
  let closed = false;
  let error = '';
  let lastSent = 0;
  let sentRead = 0;
  const typing = new Map(); // account -> timer
  const progress = new Map(); // message id or "id/idx" -> 0..1

  const head = h('div', { class: 'room-head' });
  const log = h('div', { class: 'log', role: 'log' });
  const typingEl = h('div', { class: 'typing', 'aria-live': 'polite' });
  const jump = h('button', { type: 'button', class: 'jump', hidden: true, onclick: () => { stick(); } }, ic('down', 15), '최근 메시지로');
  const refEl = h('div', { class: 'ref', hidden: true });
  const filesEl = h('div', { class: 'put', hidden: true });
  const ta = h('textarea', { rows: 1, placeholder: '메시지 입력', 'aria-label': '메시지 입력', value: drafts.get(key) || '', oninput: () => {
    drafts.set(key, ta.value);
    grow();
    if (ta.value && Date.now() - lastSent > 3000) { lastSent = Date.now(); invoke('chat_typing', { conn, room: id }).catch(() => {}); }
  } });
  const go = h('button', { type: 'button', class: 'round go', title: '보내기', 'aria-label': '보내기', onclick: () => submit() }, ic('send', 19));
  const add = h('button', { type: 'button', class: 'round', title: '파일 첨부', 'aria-label': '파일 첨부', onclick: async () => addFiles(await ChatHost.pickFiles()) }, ic('clip', 19));
  const write = h('div', { class: 'write' }, jump, refEl, filesEl, h('div', { class: 'box' }, add, ta, go));
  const el = h('div', { class: 'room' }, head, log, typingEl, write);

  const atEnd = () => log.scrollHeight - log.scrollTop - log.clientHeight < 60;
  const stick = () => { log.scrollTop = log.scrollHeight; jump.hidden = true; markRead(); };
  const usable = () => { const c = Chat.conn(conn); return c && c.online && c.chat; };

  function grow() {
    ta.style.height = 'auto';
    ta.style.height = `${Math.min(ta.scrollHeight + 2, 150)}px`;
    go.disabled = !usable() || (!ta.value.trim() && !files.length);
  }

  function drawHead() {
    if (!room) return;
    const n = room.members.length;
    const st = roomState(room);
    const sub = room.kind === 'group' ? `${n}명` : st ? STATE[st] : others(room).length ? '' : '내 기기 사이에서 메모와 파일을 주고받습니다';
    const c = Chat.conn(conn);
    put(head, left, roomAvatar(room), h('div', { class: 'who' }, h('b', { class: 'cut' }, roomTitle(room)), h('span', { class: 'cut' },
      c && !c.online ? '서버에 연결하는 중…' : [sub, c?.e2ee && '종단간 암호화'].filter(Boolean).join(' · '))),
    right, iconBtn('more', '채팅방 정보', () => roomInfo(conn, id)));
    grow();
  }

  function fileView(m, f, i) {
    const k = `${m.id}/${i}`;
    if (!m.pending && !m.files_expired && PICTURE.test(f.name) && f.size <= 12 * 1048576 && pictures.get(k) !== null) {
      const img = h('img', { class: 'pic', alt: f.name, title: f.name, onclick: () => lookAt(m, f, i) });
      if (pictures.has(k)) img.src = pictures.get(k);
      else {
        img.classList.add('wait');
        const end = atEnd();
        invoke('chat_picture', { conn, room: id, id: m.id, idx: i }).then((u) => {
          pictures.set(k, u);
          img.onload = () => { img.classList.remove('wait'); if (end) stick(); };
          img.src = u;
        }).catch(() => { pictures.set(k, null); draw(); });
      }
      return img;
    }
    const p = progress.get(m.pending ? m.id : k);
    const act = async (action) => {
      if (progress.has(k)) return;
      progress.set(k, 0);
      draw();
      try {
        const r = await invoke('chat_file', { conn, room: id, id: m.id, idx: i, action });
        if (action === 'save' && r) ChatHost.toast(`저장했습니다: ${base(r)}`);
      } catch (e) { ChatHost.toast(errText(e)); }
      progress.delete(k);
      draw();
    };
    const safe = !PROGRAM.test(f.name);
    const ready = !m.pending && !m.files_expired && p == null;
    const items = [safe && ['pop', '열기', () => act('open')], ChatHost.touch && ['share', '공유', () => act('share')], ['save', '저장', () => act('save')]].filter(Boolean);
    // A phone has no room for the buttons: the card opens them as a menu.
    const menu = ready && ChatHost.touch && (() => {
      const close = ChatHost.dialog(f.name, h('div', { class: 'menu' }, items.map(([i, t, g]) => h('button', { type: 'button', onclick: async () => { await close(); g(); } }, ic(i, 18), t))), {});
    });
    return h('div', { class: 'fcard', role: menu ? 'button' : null, tabindex: menu ? 0 : null, onclick: menu || null }, ic('file', 20),
      h('div', { class: 'i' }, h('b', { class: 'cut', title: f.name }, f.name),
        p != null ? h('progress', { max: 1, value: p }) : h('span', {}, m.files_expired ? '보관 기간이 지나 삭제됨' : size(f.size))),
      ready && !ChatHost.touch && items.map(([i, t, g]) => iconBtn(i, t, g)));
  }

  function lookAt(m, f, i) {
    const img = h('img', { src: pictures.get(`${m.id}/${i}`), alt: f.name, style: 'max-width:100%;max-height:70vh;border-radius:8px;display:block;margin:0 auto' });
    ChatHost.dialog(f.name, img, { ok: '저장', wide: true, onok: async () => {
      try { await invoke('chat_file', { conn, room: id, id: m.id, idx: i, action: 'save' }); ChatHost.toast('저장했습니다'); } catch (e) { ChatHost.toast(errText(e)); }
    } });
  }

  const answer = (m) => {
    ref = { id: m.id, name: m.from_name, text: brief(m).slice(0, 140) };
    drawRef();
    ta.focus();
  };
  const remove = (m) => ChatHost.dialog('메시지 삭제', h('p', {}, '모든 사람의 대화에서 지웁니다. 되돌릴 수 없습니다.'), { ok: '삭제', danger: true, onok: () =>
    invoke('chat_delete', { conn, room: id, id: m.id }).catch((e) => ChatHost.toast(errText(e))) });
  const copy = (m) => navigator.clipboard.writeText(m.text).then(() => ChatHost.toast('복사했습니다'), () => ChatHost.toast('복사하지 못했습니다'));
  const actions = (m) => [
    ['reply', '답장', () => answer(m)],
    m.text && ['copy', '복사', () => copy(m)],
    m.from === room.me && ['trash', '삭제', () => remove(m)],
  ].filter(Boolean);

  function line(m, first, tail) {
    const me = m.from === room.me;
    const normal = !m.deleted && !m.locked && !m.pending;
    const unread = me || room.kind === 'group' ? room.members.filter((x) => x.account !== m.from && x.read < m.seq).length : 0;
    const body = m.deleted ? h('div', { class: 'bubble gone' }, '삭제된 메시지입니다')
      : m.locked ? h('div', { class: 'bubble gone' }, ic('lock', 13), ' 암호화된 메시지입니다. 내 다른 기기나 참여자가 접속하면 열립니다.')
        : [
          (m.text || m.reply) && h('div', { class: 'bubble' }, m.reply && h('span', { class: 'quote', onclick: () => jumpTo(m.reply.id) }, h('b', {}, m.reply.name), h('span', {}, m.reply.text)), linkify(m.text)),
          m.files.map((f, i) => fileView(m, f, i)),
        ];
    const meta = m.failed ? h('span', { class: 'er' }, '보내지 못함') : m.pending ? '보내는 중…' : [!m.deleted && unread > 0 && h('b', { title: `${unread}명이 아직 읽지 않았습니다` }, unread), tail && clock(m.ts)];
    const e = h('div', { class: `line${me ? ' me' : ''}${first ? ' first' : ''}`, 'data-id': m.id },
      !me && h('div', { class: 'face' }, first && avatar(m.from_name)),
      h('div', { class: 'stack' }, !me && first && room.kind === 'group' && h('div', { class: 'name cut' }, m.from_name), body,
        m.failed && h('div', { class: 'retry' }, h('span', { class: 'er' }, m.error), ' ', h('a', { onclick: () => send(m) }, '다시 보내기'), ' · ', h('a', { onclick: () => { pending = pending.filter((x) => x !== m); draw(); } }, '지우기'))),
      h('div', { class: 'meta' }, meta),
      normal && !ChatHost.touch && h('div', { class: 'acts' }, actions(m).map(([i, t, f]) => h('button', { type: 'button', title: t, 'aria-label': t, onclick: f }, ic(i, 14)))));
    if (normal && ChatHost.touch) longPress(e, () => {
      const close = ChatHost.dialog('', h('div', { class: 'menu' }, actions(m).map(([i, t, f]) => h('button', { type: 'button', onclick: async () => { await close(); f(); } }, ic(i, 18), t))), {});
    });
    return e;
  }

  function jumpTo(mid) {
    const e = log.querySelector(`[data-id="${CSS.escape(mid)}"]`);
    if (!e) return ChatHost.toast('이전 메시지를 더 불러오면 볼 수 있습니다');
    e.scrollIntoView({ block: 'center' });
    e.classList.add('flash');
    setTimeout(() => e.classList.remove('flash'), 1300);
  }

  function draw() {
    if (!room || closed) return;
    const end = atEnd();
    const bottom = log.scrollHeight - log.scrollTop;
    const all = [...msgs, ...pending];
    const out = [];
    if (error) out.push(h('div', { class: 'edge er' }, error));
    else if (!loaded) out.push(h('div', { class: 'edge' }, '불러오는 중…'));
    else if (more) out.push(h('button', { type: 'button', class: 'edge link', onclick: older }, '이전 메시지 보기'));
    else if (!all.length) out.push(h('div', { class: 'edge' }, '첫 메시지를 보내 보세요'));
    let prev = null;
    all.forEach((m, i) => {
      if (!prev || !sameDay(prev.ts, m.ts)) { out.push(h('div', { class: 'day' }, dayName(m.ts))); prev = null; }
      if (m.kind === 'sys') { out.push(h('div', { class: 'sys' }, sysText(m))); prev = null; return; }
      const next = all[i + 1];
      const same = (a, b) => a && b && a.kind === 'msg' && b.kind === 'msg' && a.from === b.from && b.ts - a.ts < 300000 && sameDay(a.ts, b.ts);
      out.push(line(m, !same(prev, m), !same(m, next) || clock(m.ts) !== clock(next.ts)));
      prev = m;
    });
    put(log, out);
    // Stay at the end, or keep what is being read where it is.
    if (end) stick(); else { log.scrollTop = log.scrollHeight - bottom; jump.hidden = atEnd(); }
  }

  function drawRef() {
    refEl.hidden = !ref;
    if (ref) put(refEl, h('div', {}, h('b', {}, `${ref.name}에게 답장`), h('div', { class: 'cut mu' }, ref.text)), iconBtn('x', '답장 취소', () => { ref = null; drawRef(); }));
  }
  function drawFiles() {
    filesEl.hidden = !files.length;
    put(filesEl, files.map((f) => h('span', { class: 'fchip' }, h('span', { class: 'cut', title: f.name }, f.name), h('span', { class: 'mu' }, f.size != null ? size(f.size) : ''),
      h('button', { type: 'button', 'aria-label': `${f.name} 빼기`, onclick: () => { files = files.filter((x) => x !== f); ChatHost.dropFile?.(f); drawFiles(); } }, ic('x', 13)))));
    grow();
  }
  function addFiles(list) {
    files.push(...(list || []).filter((f) => !files.some((x) => x.ref === f.ref)));
    drawFiles();
    ta.focus();
  }

  async function send(m) {
    m.failed = false;
    draw();
    try {
      await invoke('chat_send', { msg: { conn, room: id, id: m.id, text: m.text, files: m.refs, reply: m.reply } });
      pending = pending.filter((x) => x !== m);
      await reload();
    } catch (e) {
      m.failed = true;
      m.error = errText(e);
    }
    progress.delete(m.id);
    draw();
  }
  function submit() {
    const text = ta.value.trim();
    if (go.disabled || (!text && !files.length)) return;
    const m = { id: newId(), kind: 'msg', pending: true, from: room.me, from_name: '', seq: Infinity, ts: Date.now(), text, reply: ref, files: files.map((f) => ({ name: f.name, size: f.size || 0 })), refs: files.map((f) => f.ref) };
    pending.push(m);
    ta.value = '';
    drafts.delete(key);
    files = [];
    ref = null;
    drawRef();
    drawFiles();
    send(m);
    stick();
    ta.focus();
  }

  const take = (p) => { msgs = p.msgs; more = p.more; loaded = loaded || p.loaded; pending = pending.filter((x) => !msgs.some((y) => y.id === x.id)); };
  async function reload() {
    const had = msgs[msgs.length - 1]?.seq || 0;
    take(await invoke('chat_messages', { conn, room: id }));
    // Who has just written is no longer typing.
    for (const m of msgs) if (m.seq > had && typing.has(m.from)) { clearTimeout(typing.get(m.from)); typing.delete(m.from); drawTyping(); }
  }
  let loading = false;
  async function older() {
    if (loading || !more || !usable()) return;
    loading = true;
    try { take(await invoke('chat_older', { conn, room: id })); draw(); } catch (e) { ChatHost.toast(errText(e)); }
    loading = false;
  }

  const onScreen = () => !closed && el.isConnected && document.visibilityState === 'visible' && (ChatHost.touch || document.hasFocus());
  function markRead() {
    const last = msgs[msgs.length - 1]?.seq || 0;
    if (!room || !onScreen() || !atEnd() || !usable() || last <= Math.max(room.read, sentRead)) return;
    sentRead = last;
    invoke('chat_read', { conn, room: id, seq: last }).catch(() => { sentRead = 0; });
  }
  const look = () => { ChatHost.viewing(onScreen() ? conn : '', onScreen() ? id : ''); markRead(); };

  log.addEventListener('scroll', () => { jump.hidden = atEnd(); if (atEnd()) markRead(); if (log.scrollTop < 80) older(); });
  ta.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && !e.shiftKey && !composing(e) && !ChatHost.touch) { e.preventDefault(); submit(); }
    if (e.key === 'Escape' && ref) { e.stopPropagation(); ref = null; drawRef(); }
  });
  window.addEventListener('focus', look);
  window.addEventListener('blur', look);
  document.addEventListener('visibilitychange', look);
  // Opening the keyboard or resizing keeps the newest message in view.
  let wasEnd = true;
  log.addEventListener('scroll', () => { wasEnd = atEnd(); });
  const ro = new ResizeObserver(() => { if (wasEnd) stick(); });
  ro.observe(log);

  /** The page calls this after reloading `Chat`. */
  async function refresh() {
    room = Chat.room(conn, id) || room;
    if (loaded) await reload().catch(() => {});
    else await open();
    drawHead();
    draw();
    markRead();
  }
  async function open() {
    try { take(await invoke('chat_open', { conn, room: id })); loaded = true; error = ''; } catch (e) {
      // Offline: what is on this device.
      try { await reload(); } catch { /* the room is gone */ }
      if (!loaded) error = errText(e);
    }
  }
  const un = [
    listen('chat-typing', ({ payload: p }) => {
      if (p.conn !== conn || p.room !== id || !room) return;
      clearTimeout(typing.get(p.account));
      typing.set(p.account, setTimeout(() => { typing.delete(p.account); drawTyping(); }, 4500));
      drawTyping();
    }),
    listen('chat-progress', ({ payload: p }) => {
      progress.set(p.id, p.total ? p.done / p.total : 0);
      const e = [...log.querySelectorAll('.line')].find((x) => p.id.split('/')[0] === x.dataset.id);
      const bar = e?.querySelectorAll('progress')[0];
      if (bar) bar.value = progress.get(p.id);
    }),
  ];
  function drawTyping() {
    const names = room.members.filter((m) => typing.has(m.account)).map(memberName);
    typingEl.textContent = names.length ? `${names.slice(0, 3).join(', ')}님이 입력 중…` : '';
  }

  drawHead();
  drawFiles();
  open().then(() => { drawHead(); draw(); stick(); look(); });
  requestAnimationFrame(grow);
  return {
    el, conn, id, refresh, addFiles,
    focus: () => { if (!ChatHost.touch) ta.focus(); look(); },
    close: () => {
      closed = true;
      ro.disconnect();
      un.forEach((p) => p.then((f) => f()));
      window.removeEventListener('focus', look);
      window.removeEventListener('blur', look);
      document.removeEventListener('visibilitychange', look);
      for (const f of files) ChatHost.dropFile?.(f);
      ChatHost.viewing('', '');
    },
  };
}

function longPress(el, f) {
  let t = 0;
  const stop = () => clearTimeout(t);
  el.addEventListener('touchstart', () => { t = setTimeout(f, 450); }, { passive: true });
  for (const e of ['touchend', 'touchmove', 'touchcancel']) el.addEventListener(e, stop, { passive: true });
  el.addEventListener('contextmenu', (e) => e.preventDefault());
}

// ---------------------------------------------------------------- dialogs

/** Search and check people; `sel` is a Set of accounts. */
function peoplePicker(list, sel, onchange) {
  const q = h('input', { type: 'search', placeholder: '이름 검색', 'aria-label': '이름 검색', oninput: () => draw() });
  const box = h('div', { class: 'picklist' });
  const draw = () => {
    const s = q.value.trim().toLowerCase();
    const shown = list.filter((p) => !s || `${p.name} ${p.username}`.toLowerCase().includes(s));
    put(box, shown.length ? shown.map((p) => {
      const cb = h('input', { type: 'checkbox', checked: sel.has(p.account), onchange: () => { cb.checked ? sel.add(p.account) : sel.delete(p.account); onchange?.(); } });
      return h('label', { class: 'row' }, cb, avatar(p.name, p.state, 'sm'), h('span', { class: 'cut' }, p.name), p.username && h('span', { class: 'mu cut' }, `@${p.username}`));
    }) : h('div', { class: 'mu none' }, '찾는 사람이 없습니다'));
  };
  draw();
  return h('div', { class: 'picker' }, q, box);
}

/** Asks for people and opens a room with them. */
function newChat(open, { conn, members = [], name = '' } = {}) {
  const usable = Chat.usable().filter((c) => c.online);
  if (!usable.length) return ChatHost.toast(Chat.status.length ? '채팅을 쓸 수 있는 서버에 연결되어 있지 않습니다' : '채팅을 하려면 릴레이 서버에 연결하세요');
  let cur = usable.find((c) => c.id === conn) || usable[0];
  const sel = new Set(members);
  const nameEl = h('input', { value: name, maxlength: 80, placeholder: '비워 두면 참여자 이름으로 표시' });
  const nameRow = h('label', { class: 'f' }, '채팅방 이름', nameEl);
  const body = h('div', { class: 'form' });
  const sync = () => { nameRow.hidden = sel.size < 2; };
  const draw = () => {
    put(body,
      usable.length > 1 && h('label', { class: 'f' }, '서버', h('select', { onchange: (e) => { cur = usable[e.target.selectedIndex]; sel.clear(); draw(); } }, usable.map((c) => h('option', { selected: c === cur }, c.label)))),
      nameRow, peoplePicker(ChatHost.contacts(cur.id).filter((c) => !c.me), sel, sync),
      h('button', { type: 'button', class: 'link self', onclick: async () => { await close(); start([]); } }, '나와의 채팅 열기'));
    sync();
  };
  const start = async (list) => {
    try { open(cur.id, await invoke('chat_create', { conn: cur.id, members: list, name: list.length > 1 ? nameEl.value.trim() : '', direct: list.length < 2 && !name })); } catch (e) { ChatHost.toast(errText(e)); }
  };
  draw();
  const close = ChatHost.dialog('새 채팅', body, { ok: '채팅 시작', onok: () => {
    if (!sel.size) { ChatHost.toast('대화할 사람을 고르세요'); return false; }
    start([...sel]);
  } });
}

async function directChat(conn, account, open) {
  try { open(conn, await invoke('chat_create', { conn, members: [account], name: '', direct: true })); } catch (e) { ChatHost.toast(errText(e)); }
}

/** Members and settings of a room. */
function roomInfo(conn, id) {
  const r = Chat.room(conn, id);
  if (!r) return;
  const run = (p) => p.catch((e) => ChatHost.toast(errText(e)));
  const known = ChatHost.contacts(conn);
  const act = (icon, label, f, cls = '') => h('button', { type: 'button', class: cls, onclick: async () => { await close(); f(); } }, ic(icon, 17), label);
  const rename = () => {
    const i = h('input', { value: r.name, maxlength: 80, placeholder: '채팅방 이름' });
    ChatHost.dialog('채팅방 이름 바꾸기', i, { ok: '바꾸기', onok: () => { run(invoke('chat_rename', { conn, room: id, name: i.value })); } });
    i.focus();
  };
  const invite = () => {
    const sel = new Set();
    const list = known.filter((c) => !c.me && !r.members.some((m) => m.account === c.account));
    ChatHost.dialog('대화 상대 초대', h('div', { class: 'form' }, h('p', { class: 'mu' }, '초대한 사람은 이전 대화도 모두 볼 수 있습니다.'), peoplePicker(list, sel)), { ok: '초대', onok: () => {
      if (!sel.size) return false;
      run(invoke('chat_invite', { conn, room: id, members: [...sel] }));
    } });
  };
  const leave = () => ChatHost.dialog('채팅방 나가기', h('p', {}, '나가면 이 채팅방의 대화를 더 볼 수 없습니다. 다른 사람의 초대로만 다시 들어올 수 있습니다.'), { ok: '나가기', danger: true, onok: () => { run(invoke('chat_leave', { conn, room: id })); } });
  const close = ChatHost.dialog(roomTitle(r), h('div', { class: 'info' },
    h('div', { class: 'menu' },
      act(r.muted ? 'bell' : 'mute', r.muted ? '알림 켜기' : '알림 끄기', () => run(invoke('chat_mute', { conn, room: id, on: !r.muted }))),
      r.kind === 'group' && [act('invite', '대화 상대 초대', invite), act('pen', '이름 바꾸기', rename), act('exit', '채팅방 나가기', leave, 'danger')]),
    h('div', { class: 'sec' }, `참여자 ${r.members.length}명`),
    h('div', { class: 'picklist' }, r.members.map((m) => h('div', { class: 'row' }, avatar(memberName(m), known.find((c) => c.account === m.account)?.state || (m.account === r.me ? 'online' : 'off'), 'sm'),
      h('span', { class: 'cut' }, memberName(m)), m.account === r.me ? h('span', { class: 'mu' }, '나') : m.username && h('span', { class: 'mu cut' }, `@${m.username}`))))), {});
}
