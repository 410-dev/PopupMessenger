'use strict';
// Chat rooms, shared by the desktop and mobile pages. The page provides `ChatHost`:
//   contacts(conn)      people of a connection: [{account, name, username, state, me}]
//   dialog(title, body, {ok, danger, onok, cancel, wide})  a sheet with buttons; returns close()
//   toast(text), pickFiles(limits) -> [{ref, name, size}], dropFile(f)
//   viewing(conn, room) tells the app what is on screen (no notifications for it)
//   unsent(yes)         (optional) something is written and not sent
//   takeFiles(files)    pasted File objects as what pickFiles gives
//   pasteNative()       (optional) the same for what only the app can read
//   still(f)            (optional) a still of a picked video
//   touch               a phone: long press instead of hover, Enter makes a new line
//   lan                 (computers) chats with LAN devices that use no relay of ours:
//                       their contacts are contacts('lan')
const LAN = 'lan';
/** Chats on the LAN need no server; their commands have the same names after "lan_". */
const call = (cmd, args) => invoke((args.conn || args.msg?.conn) === LAN ? `lan_${cmd}` : cmd, args);

const Chat = {
  rooms: [],
  /** Relay connections; the LAN is not one of them. */
  status: [],
  async load() {
    const [rooms, status, lan] = await Promise.all([invoke('chat_rooms'), invoke('chat_status'), ChatHost.lan ? invoke('lan_chat_rooms') : []]);
    Chat.rooms = [...rooms, ...lan].sort((a, b) => b.ts - a.ts);
    Chat.status = status;
  },
  /** What the room list shows: not the rooms the user deleted. */
  listed: () => Chat.rooms.filter((r) => !r.hidden),
  room: (conn, id) => Chat.rooms.find((r) => r.conn === conn && r.id === id),
  unread: () => Chat.rooms.reduce((n, r) => n + (r.muted ? 0 : r.unread), 0),
  conn: (id) => (id === LAN ? { id: LAN, label: 'LAN', online: true, chat: true, me: 'me' } : Chat.status.find((c) => c.id === id)),
  usable: () => Chat.status.filter((c) => c.chat),
};

const others = (r) => r.members.filter((m) => m.account !== r.me);
const memberName = (m) => m.name || m.username || '이름 없음';
/** Whoever wrote it, as they are called now (not as the device they used was called). */
const writer = (r, m) => { const x = r.members.find((y) => y.account === m.from); return x ? memberName(x) : m.from_name; };
function roomTitle(r) {
  if (r.name) return r.name;
  const o = others(r);
  if (o.length) return o.map(memberName).join(', ');
  return r.kind === 'direct' && r.last?.from && r.last.from !== r.me ? r.last.from_name : r.kind === 'direct' ? '나와의 채팅' : '빈 채팅방';
}
function roomState(r) {
  if (r.conn === LAN) return ChatHost.lanState(r.id);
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
function roomRow(r, { on, onclick, ondblclick, onmenu }) {
  const last = r.last;
  const mine = last && last.kind === 'msg' && last.from === r.me;
  return h('div', { class: `row roomrow${on ? ' on' : ''}${r.unread ? ' unread' : ''}`, role: 'button', tabindex: 0, onclick, ondblclick, oncontextmenu: onmenu,
    onkeydown: (e) => { if (e.key === 'Enter') onclick(); } },
  roomAvatar(r),
  h('div', { class: 'main' },
    h('div', { class: 't1' }, h('b', { class: 'cut' }, roomTitle(r)), r.kind === 'group' && h('span', { class: 'mu num' }, r.members.length),
      r.muted && h('span', { class: 'mu', title: '알림 꺼짐' }, ic('mute', 13)), h('span', { class: 'when' }, r.conn === LAN && h('span', { class: 'tag lan', title: '릴레이 계정이 없는 같은 네트워크의 기기입니다. 대화는 이 컴퓨터에만 저장됩니다' }, 'LAN'), time(r.ts))),
    h('div', { class: 't2' }, h('span', { class: 'cut' }, last ? (mine ? '나: ' : r.kind === 'group' && last.kind === 'msg' ? `${writer(r, last)}: ` : '') + brief(last) : '아직 메시지가 없습니다'),
      count(r.unread, r.muted))));
}

const PICTURE = /\.(png|jpe?g|jfif|gif|webp|hei[cf])$/i;
const PICTURE_MAX = 30 * 1048576; // as in chat.rs
const isPicture = (f) => PICTURE.test(f.name) && f.size != null && f.size <= PICTURE_MAX;
// Double-clicking a program someone sent must not run it: these are saved instead.
const PROGRAM = /\.(exe|msi|bat|cmd|com|scr|ps1|vbs|js|jse|wsf|hta|lnk|reg|jar|app|command|pkg|dmg|sh|desktop|appimage|deb|rpm)$/i;
const pictures = new Map(); // "message/index" -> data URL of a small copy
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
  let was = null; // whether the connection was usable
  let follow = true; // the newest message stays in view
  let past = null; // an older part of the conversation is shown: {msgs, older, newer}
  let held = false; // a message is being swiped: do not redraw under the finger
  let late = false;
  const shots = new Map(); // "message/index" -> its <img>, kept so that redrawing does not flicker
  const failed = new Set(); // pictures that could not be loaded; tried again when online again
  let known = null; // ids of the messages shown so far: only new ones pop in
  const born = new Map(); // id -> when it appeared
  const typing = new Map(); // account -> timer
  const progress = new Map(); // message id or "id/idx" -> 0..1

  const head = h('div', { class: 'room-head' });
  const log = h('div', { class: 'log', role: 'log' });
  const typingEl = h('div', { class: 'line first writing', role: 'status' });
  const jump = h('button', { type: 'button', class: 'jump', hidden: true, onclick: () => latest() }, ic('down', 15), '최근 메시지로');
  const refEl = h('div', { class: 'ref', hidden: true });
  const filesEl = h('div', { class: 'put', hidden: true });
  const ta = h('textarea', { rows: 1, placeholder: '메시지 입력', 'aria-label': '메시지 입력', value: drafts.get(key) || '', oninput: () => {
    drafts.set(key, ta.value);
    grow();
    clearTimeout(ahead);
    if (/https?:\/\//i.test(ta.value)) ahead = setTimeout(() => invoke('chat_link_ahead', { text: ta.value }).catch(() => {}), 900);
    if (ta.value && Date.now() - lastSent > 3000) { lastSent = Date.now(); call('chat_typing', { conn, room: id }).catch(() => {}); }
  } });
  let ahead = 0;
  const go = h('button', { type: 'button', class: 'round go', title: '보내기', 'aria-label': '보내기', onclick: () => submit() }, ic('send', 19));
  const add = h('button', { type: 'button', class: 'round', title: '파일 첨부', 'aria-label': '파일 첨부', onclick: async () => addFiles(await ChatHost.pickFiles()) }, ic('clip', 19));
  const box = h('div', { class: 'box' }, refEl, filesEl, h('div', { class: 'bar1' }, add, ta, go));
  const write = h('div', { class: 'write' }, jump, box);
  /** Who it is, large and in the middle: phones, and computers with the next look. */
  const tall = () => ChatHost.touch || Theme.now.next;
  const el = h('div', { class: 'room' }, ChatHost.touch ? [log, head] : [head, log], write);

  const atEnd = () => log.scrollHeight - log.scrollTop - log.clientHeight < 60;
  let laid = ''; // sizes when last at the end
  const sizes = () => `${log.clientHeight}/${log.scrollHeight}`;
  const stick = () => { log.scrollTop = log.scrollHeight; laid = sizes(); jump.hidden = !past?.newer; markRead(); };
  /** To the newest message, wherever the user was. */
  function latest() {
    past = null;
    follow = true;
    draw();
    stick();
  }
  const usable = () => { const c = Chat.conn(conn); return c && c.online && c.chat; };

  /** Changes the writing box; if that makes it higher or lower, it springs there. */
  let morphing = null;
  let depth = 0;
  function morph(change) {
    if (depth || !box.isConnected) return change();
    const from = box.offsetHeight;
    depth++;
    change();
    depth--;
    const mine = morphing;
    morphing = null;
    mine?.cancel();
    const to = box.offsetHeight;
    if (Math.abs(to - from) < 2) return;
    morphing = spring(box, (v) => ({ height: `${from + (to - from) * v}px` }), { ms: 420, bounce: 0.55 });
    if (!morphing) return;
    box.classList.add('moving');
    const a = morphing;
    a.onfinish = a.oncancel = () => { if (morphing === a || !morphing) box.classList.remove('moving'); if (morphing === a) morphing = null; };
  }
  function grow() {
    morph(() => {
      ta.style.height = 'auto';
      ta.style.height = `${Math.min(ta.scrollHeight, 150)}px`;
    });
    go.disabled = !usable() || (!ta.value.trim() && !files.length);
    // An update does not start the app again over something half written.
    ChatHost.unsent?.(!!ta.value.trim() || files.length > 0 || [...drafts.values()].some((t) => t.trim()));
  }

  const at = { conn, id, el, room: () => room, goTo };
  const info = () => roomInfo(conn, id, { search: () => openSearch(at), media: () => openMedia(at) });
  function drawHead() {
    if (!room) return;
    const n = room.members.length;
    const st = roomState(room);
    const sub = conn === LAN ? `${STATE[st] || ''} · 이 컴퓨터에만 저장` : room.kind === 'group' ? `${n}명` : st ? STATE[st] : others(room).length ? '' : '내 기기 사이에서 메모와 파일을 주고받습니다';
    const c = Chat.conn(conn);
    el.classList.toggle('tall', tall());
    if (tall()) {
      const note = conn === LAN ? `${STATE[st] || ''} · 이 컴퓨터에만 저장` : null;
      put(head, h('div', { class: 'ends' }, left), h('button', { type: 'button', class: 'whom', 'aria-label': `${roomTitle(room)} 정보`, title: note, onclick: info }, roomAvatar(room, 'big'),
        h('span', { class: 'nm' }, c?.e2ee && ic('lock', 12), h('b', { class: 'cut' }, roomTitle(room)), room.kind === 'group' && h('span', { class: 'mu num' }, n), conn === LAN && h('span', { class: 'tag lan' }, 'LAN')),
        c && !c.online && h('span', { class: 'mu wait' }, '서버에 연결하는 중…')), h('div', { class: 'ends' }, right, iconBtn('search', '대화 검색', () => openSearch(at), { px: ChatHost.touch ? 20 : 17, class: 'seek' }), iconBtn('more', '채팅방 정보', info, { px: ChatHost.touch ? 22 : 18 })));
      return grow();
    }
    put(head, left, roomAvatar(room), h('div', { class: 'who' }, h('b', { class: 'cut' }, roomTitle(room)), h('span', { class: 'cut' },
      c && !c.online ? '서버에 연결하는 중…' : [sub, c?.e2ee && '종단간 암호화'].filter(Boolean).join(' · '))),
    right, iconBtn('search', '대화 검색', () => openSearch(at)), iconBtn('more', '채팅방 정보', info));
    grow();
  }

  function fileView(m, f, i) {
    const k = `${m.id}/${i}`;
    const p = progress.get(m.pending ? m.id : k);
    if (!m.files_expired && isPicture(f) && !failed.has(k) && (!m.pending || f.thumb)) {
      if (!pictures.has(k) && f.thumb) pictures.set(k, f.thumb);
      const img = shots.get(k) || picture(k, m, i, f);
      img.onclick = m.pending ? null : () => { const all = picturesOf(m); lookAt(at, all.map((x) => ({ m, i: x })), all.indexOf(i)); };
      return m.pending && !m.failed ? h('div', { class: 'sending' }, img, h('progress', { max: 1, value: p || 0 })) : img;
    }
    const act = async (action) => {
      if (progress.has(k)) return;
      progress.set(k, 0);
      draw();
      try {
        const r = await call('chat_file', { conn, room: id, id: m.id, idx: i, action });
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
    const card = h('div', { class: 'fcard', role: menu ? 'button' : null, tabindex: menu ? 0 : null, onclick: menu || null }, ic('file', 20),
      h('div', { class: 'i' }, h('b', { class: 'cut', title: f.name }, f.name),
        p != null ? h('progress', { max: 1, value: p }) : h('span', {}, m.files_expired ? '보관 기간이 지나 삭제됨' : size(f.size))),
      ready && !ChatHost.touch && items.map(([i, t, g]) => iconBtn(i, t, g)));
    if (!f.poster || m.files_expired) return card;
    return h('div', { class: 'clip' }, h('button', { type: 'button', class: 'still', 'aria-label': `${f.name} 재생`, disabled: !ready, onclick: () => act('open') }, h('img', { src: f.poster, alt: '' }), h('i', { class: 'play' }, ic('play', 22))), card);
  }

  /** The attachments: several pictures sent together are one block. */
  function filesView(m) {
    const many = m.files_expired || (m.pending && m.files.some((f) => isPicture(f) && !f.thumb)) ? [] : m.files.map((f, i) => i).filter((i) => isPicture(m.files[i]) && !failed.has(`${m.id}/${i}`));
    if (many.length < 2) return m.files.map((f, i) => fileView(m, f, i));
    const sending = m.pending && !m.failed;
    const tiles = many.map((i) => { const v = fileView({ ...m, failed: true }, m.files[i], i); v.onclick = m.pending ? null : () => lookAt(at, many.map((x) => ({ m, i: x })), many.indexOf(i)); return v; });
    const grid = h('div', { class: `grid n${many.length === 2 || many.length === 4 ? 2 : 3}${many.length % 3 === 1 && many.length > 4 ? ' one' : many.length % 3 === 2 && many.length > 4 ? ' two' : ''}`, role: 'group', 'aria-label': `사진 ${many.length}장` }, tiles);
    return [sending ? h('div', { class: 'sending' }, grid, h('progress', { max: 1, value: progress.get(m.id) || 0 })) : grid,
      m.files.map((f, i) => (many.includes(i) ? null : fileView(m, f, i)))];
  }

  /** What a link in the message leads to, made by the sender's device. */
  function linkCard(m) {
    const p = m.preview;
    if (!p?.url || m.deleted || !linkify(m.text).some((x) => x.href0 === p.url)) return null;
    const go = () => openUrl(p.url);
    return h('div', { class: `lcard${p.image && p.w >= p.h * 1.3 ? ' big' : ''}`, role: 'link', tabindex: 0, title: p.url, onclick: go, onkeydown: (e) => { if (e.key === 'Enter') go(); } },
      p.image && h('img', { src: p.image, alt: '', draggable: false, style: p.w && p.h ? `aspect-ratio: ${Math.max(1, Math.min(2.4, p.w / p.h))}` : null }),
      h('div', { class: 'i' }, h('b', {}, p.title), p.desc && h('span', { class: 'd' }, p.desc), h('span', { class: 'cut s' }, p.site || new URL(p.url).hostname)));
  }

  /** The small copy of a picture. What cannot be shown becomes a card like other files. */
  function picture(k, m, i, f) {
    const img = h('img', { class: 'pic wait', alt: f.name, title: f.name, draggable: false });
    const give = () => { shots.delete(k); pictures.delete(k); failed.add(k); draw(); };
    shots.set(k, img);
    img.onload = () => { img.classList.remove('wait'); if (follow) stick(); };
    img.onerror = give;
    if (pictures.has(k)) img.src = pictures.get(k);
    else call('chat_picture', { conn, room: id, id: m.id, idx: i, thumb: true }).then((u) => { pictures.set(k, u); img.src = u; }, give);
    return img;
  }

  const answer = (m) => {
    ref = { id: m.id, name: writer(room, m), text: brief(m).slice(0, 140) };
    drawRef();
    ta.focus();
  };
  const remove = (m) => ChatHost.dialog('메시지 삭제', h('p', {}, '모든 사람의 대화에서 지웁니다. 되돌릴 수 없습니다.'), { ok: '삭제', danger: true, onok: () =>
    call('chat_delete', { conn, room: id, id: m.id }).then(() => { const x = past?.msgs.find((y) => y.id === m.id); if (x) { Object.assign(x, { deleted: true, text: '', files: [] }); draw(); } }).catch((e) => ChatHost.toast(errText(e))) });
  const copy = (m) => navigator.clipboard.writeText(m.text).then(() => ChatHost.toast('복사했습니다'), () => ChatHost.toast('복사하지 못했습니다'));
  const actions = (m) => [
    ['reply', '답장', () => answer(m)],
    m.text && ['copy', '복사', () => copy(m)],
    picturesOf(m).length > 0 && ['save', picturesOf(m).length > 1 ? `사진 ${picturesOf(m).length}장 모두 저장` : '사진 저장', () => savePictures(at, m, picturesOf(m))],
    m.from === room.me && ['trash', '삭제', () => remove(m)],
  ].filter(Boolean);

  function line(m, first, tail) {
    const me = m.from === room.me;
    const normal = !m.deleted && !m.locked && !m.pending;
    const unread = me || room.kind === 'group' ? room.members.filter((x) => x.account !== m.from && x.read < m.seq).length : 0;
    const body = m.deleted ? h('div', { class: 'bubble gone' }, '삭제된 메시지입니다')
      : m.locked ? h('div', { class: 'bubble gone' }, ic('lock', 13), ' 암호화된 메시지입니다. 내 다른 기기나 참여자가 접속하면 열립니다.')
        : [
          linkCard(m),
          (m.text || m.reply) && h('div', { class: 'bubble' }, m.reply && h('span', { class: 'quote', onclick: () => jumpTo(m.reply.id) }, h('b', {}, m.reply.name), h('span', {}, m.reply.text)), linkify(m.text)),
          filesView(m),
        ];
    const meta = m.failed ? h('span', { class: 'er' }, '보내지 못함') : m.pending ? '보내는 중…' : [!m.deleted && unread > 0 && h('b', { title: `${unread}명이 아직 읽지 않았습니다` }, unread), tail && clock(m.ts)];
    const e = h('div', { class: `line${me ? ' me' : ''}${first ? ' first' : ''}`, 'data-id': m.id },
      !me && h('div', { class: 'face' }, first && avatar(writer(room, m))),
      h('div', { class: 'stack' }, !me && first && room.kind === 'group' && h('div', { class: 'name cut' }, writer(room, m)), body,
        m.failed && h('div', { class: 'retry' }, h('span', { class: 'er' }, m.error), ' ', h('a', { onclick: () => send(m) }, '다시 보내기'), ' · ', h('a', { onclick: () => { pending = pending.filter((x) => x !== m); draw(); } }, '지우기'))),
      h('div', { class: 'meta' }, meta),
      normal && !ChatHost.touch && h('div', { class: 'acts' }, actions(m).map(([i, t, f]) => h('button', { type: 'button', title: t, 'aria-label': t, onclick: f }, ic(i, 14)))));
    if (normal && ChatHost.touch) swipe(e, () => answer(m));
    if (normal && ChatHost.touch) longPress(e, () => {
      const close = ChatHost.dialog('', h('div', { class: 'menu' }, actions(m).map(([i, t, f]) => h('button', { type: 'button', onclick: async () => { await close(); f(); } }, ic(i, 18), t))), {});
    });
    return e;
  }

  /** Pulling a message sideways answers it; let go, it springs back. */
  function swipe(e, done) {
    const FAR = 56;
    let from = null;
    let dx = 0;
    let on = false;
    let far = false;
    const hint = h('span', { class: 'pull', 'aria-hidden': 'true' }, ic('reply', 18));
    e.append(hint);
    e.addEventListener('pointerdown', (ev) => {
      // The edges belong to the system's back gesture.
      if (!ev.isPrimary || ev.clientX < 20 || ev.clientX > innerWidth - 20) return;
      from = [ev.clientX, ev.clientY];
      on = far = false;
      dx = 0;
    });
    e.addEventListener('pointermove', (ev) => {
      if (!from) return;
      const x = ev.clientX - from[0], y = ev.clientY - from[1];
      if (!on) {
        if (Math.abs(y) > 12 && Math.abs(y) > Math.abs(x)) { from = null; return; }
        if (Math.abs(x) < 10 || Math.abs(x) < Math.abs(y) * 1.4) return;
        on = held = true;
        from[0] += Math.sign(x) * 10;
        e.getAnimations().forEach((a) => a.cancel());
        try { e.setPointerCapture(ev.pointerId); } catch { /* the finger is already gone */ }
        return;
      }
      // Heavier the further it goes.
      dx = Math.sign(x) * (Math.abs(x) <= FAR ? Math.abs(x) : FAR + (Math.abs(x) - FAR) * 0.22);
      e.style.transform = `translateX(${dx}px)`;
      hint.classList.toggle('end', dx < 0);
      hint.style.opacity = Math.min(1, Math.abs(dx) / FAR);
      hint.style.setProperty('--s', 0.5 + 0.5 * Math.min(1, Math.abs(dx) / FAR));
      const now = Math.abs(x) >= FAR;
      if (now !== far) { far = now; hint.classList.toggle('far', far); if (far) ChatHost.haptic?.(); }
    });
    const end = (ev) => {
      if (!from && !on) return;
      from = null;
      if (!on) return;
      on = held = false;
      const at = dx;
      e.style.transform = '';
      hint.style.opacity = '';
      hint.classList.remove('far');
      spring(e, (v) => ({ transform: `translateX(${at * (1 - v)}px)` }), { ms: 520, bounce: 0.8 });
      // The finger going up is not a tap on what is in the message.
      const eat = (c) => { c.stopPropagation(); c.preventDefault(); };
      e.addEventListener('click', eat, { capture: true, once: true });
      setTimeout(() => e.removeEventListener('click', eat, true), 60);
      if (far && ev.type === 'pointerup') done();
      if (late) setTimeout(() => { if (late && !held) draw(); }, 540);
    };
    e.addEventListener('pointerup', end);
    e.addEventListener('pointercancel', end);
  }

  function jumpTo(mid) {
    const e = log.querySelector(`[data-id="${CSS.escape(mid)}"]`);
    if (!e) return goTo(mid);
    follow = false;
    e.scrollIntoView({ block: 'center' });
    e.classList.add('flash');
    setTimeout(() => e.classList.remove('flash'), 1300);
  }

  /** Shows a message of any age, with what was said around it. */
  async function goTo(mid) {
    if (!past && msgs.some((m) => m.id === mid)) { draw(); return jumpTo(mid); }
    try {
      const r = await call('chat_around', { conn, room: id, id: mid, before: 30, after: 30 });
      past = { msgs: r.msgs, older: r.older, newer: r.newer };
      follow = false;
      r.msgs.forEach((m) => known?.add(m.id));
      draw();
      if (r.msgs.some((m) => m.id === mid)) jumpTo(mid);
    } catch (e) { ChatHost.toast(errText(e)); }
  }
  let turning = false;
  /** The next part of the conversation while an older one is shown. */
  async function turnPage(dir) {
    const p = past;
    if (turning || !p || !p[dir]) return;
    turning = true;
    try {
      const old = dir === 'older';
      const r = await call('chat_around', { conn, room: id, seq: old ? p.msgs[0].seq - 1 : p.msgs[p.msgs.length - 1].seq, before: old ? 50 : 0, after: old ? 0 : 50 });
      if (past === p) {
        r.msgs.forEach((m) => known?.add(m.id));
        const top = log.scrollTop;
        p.msgs = old ? [...r.msgs, ...p.msgs] : [...p.msgs, ...r.msgs];
        p[dir] = r[dir];
        draw();
        if (!old) log.scrollTop = top;
      }
    } catch (e) { ChatHost.toast(errText(e)); }
    turning = false;
  }
  /** What is on screen: the newest part, or an older one up to where the newest begins. */
  function onShow() {
    if (!past) return [...msgs, ...pending];
    const now = new Map(msgs.map((m) => [m.seq, m]));
    past.msgs = past.msgs.map((m) => now.get(m.seq) || m);
    const last = past.msgs[past.msgs.length - 1]?.seq || 0;
    return past.newer ? past.msgs : [...past.msgs, ...msgs.filter((m) => m.seq > last), ...pending];
  }

  /** The time goes beside a line of text, and below anything higher. */
  function placeTimes() {
    if (!log.clientHeight) return;
    const lines = [...log.querySelectorAll('.line[data-id]')].map((e) => ({ e, meta: e.querySelector('.meta'), stack: e.querySelector('.stack') })).filter((x) => x.meta?.childNodes.length);
    for (const x of lines) if (x.meta.parentNode !== x.e) x.stack.after(x.meta);
    const one = lines.map((x) => x.stack.querySelector(':scope > .bubble')).find(Boolean);
    if (!one) return;
    const s = getComputedStyle(one);
    const most = parseFloat(s.lineHeight) * 1.5 + parseFloat(s.paddingTop) + parseFloat(s.paddingBottom);
    const tall = lines.filter((x) => { const k = [...x.stack.children].filter((c) => !c.classList.contains('name')); return k.length > 1 || (k[0]?.offsetHeight || 0) > most; });
    for (const x of tall) x.stack.append(x.meta);
  }

  function draw() {
    if (!room || closed) return;
    if (held) { late = true; return; }
    late = false;
    const end = follow;
    const bottom = log.scrollHeight - log.scrollTop;
    const all = onShow();
    const out = [];
    if (error) out.push(h('div', { class: 'edge er' }, error));
    else if (!loaded) out.push(h('div', { class: 'edge' }, '불러오는 중…'));
    else if (past ? past.older : more) out.push(h('button', { type: 'button', class: 'edge link', onclick: older }, '이전 메시지 보기'));
    else if (!all.length) out.push(h('div', { class: 'edge' }, '첫 메시지를 보내 보세요'));
    let prev = null;
    all.forEach((m, i) => {
      if (!prev || !sameDay(prev.ts, m.ts)) { out.push(h('div', { class: 'day' }, dayName(m.ts))); prev = null; }
      if (m.kind === 'sys') { out.push(h('div', { class: 'sys' }, sysText(m))); prev = null; return; }
      const next = all[i + 1];
      const same = (a, b) => a && b && a.kind === 'msg' && b.kind === 'msg' && a.from === b.from && b.ts - a.ts < 300000 && sameDay(a.ts, b.ts);
      const e = line(m, !same(prev, m), !same(m, next) || clock(m.ts) !== clock(next.ts));
      if (known && !known.has(m.id)) { known.add(m.id); if (i >= all.length - 5) born.set(m.id, Date.now()); }
      // Drawn again meanwhile (sent, read): the movement goes on where it was.
      const age = Date.now() - (born.get(m.id) || 0);
      if (age < 420) { e.classList.add('new'); e.style.animationDelay = `${-age}ms`; } else born.delete(m.id);
      out.push(e);
      prev = m;
    });
    if (!known && loaded) known = new Set(all.map((m) => m.id));
    if (typingEl.childNodes.length) out.push(typingEl);
    put(log, out);
    placeTimes();
    // Stay at the end, or keep what is being read where it is.
    if (end) stick(); else { log.scrollTop = log.scrollHeight - bottom; jump.hidden = atEnd() && !past?.newer; }
  }

  function drawRef() {
    morph(() => {
      refEl.hidden = !ref;
      if (ref) put(refEl, ic('reply', 17), h('div', { class: 'cut', title: `${ref.name}에게 답장` }, h('b', {}, ref.name), ` ${ref.text}`), iconBtn('x', '답장 취소', () => { ref = null; drawRef(); }, { px: 14 }));
    });
  }
  function drawFiles() {
    morph(() => drawChips());
    grow();
  }
  function drawChips() {
    filesEl.hidden = !files.length;
    put(filesEl, files.map((f) => h('span', { class: `fchip${f.thumb ? ' shot' : ''}` }, f.thumb && h('img', { src: f.thumb, alt: '', onerror: () => { f.thumb = null; drawFiles(); } }), h('span', { class: 'cut', title: f.name }, f.name), h('span', { class: 'mu' }, f.size != null ? size(f.size) : ''),
      h('button', { type: 'button', 'aria-label': `${f.name} 빼기`, onclick: () => { files = files.filter((x) => x !== f); ChatHost.dropFile?.(f); drawFiles(); } }, ic('x', 13)))));
  }
  function addFiles(list) {
    const more = (list || []).filter((f) => !files.some((x) => x.ref === f.ref));
    files.push(...more);
    for (const f of more) {
      if (isPicture(f)) invoke('file_thumb', { ref: f.ref }).then((u) => { f.thumb = u; if (files.includes(f)) drawFiles(); }, () => {});
      else if (isVideo(f) && ChatHost.still) f.making = ChatHost.still(f).then((u) => { if (u) { f.thumb = f.poster = u; if (files.includes(f)) drawFiles(); } }, () => {});
    }
    drawFiles();
    ta.focus();
  }

  async function send(m) {
    m.failed = false;
    draw();
    try {
      // The stills of videos are usually there by now.
      if (m.made) await Promise.race([m.made, new Promise((r) => setTimeout(r, 4000))]);
      const posters = Object.fromEntries(m.picked.map((f, i) => [i, f.poster]).filter((x) => x[1]));
      await call('chat_send', { msg: { conn, room: id, id: m.id, text: m.text, files: m.refs, reply: m.reply, posters } });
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
    const m = { id: newId(), kind: 'msg', pending: true, from: room.me, from_name: '', seq: Infinity, ts: Date.now(), text, reply: ref, files: files.map((f) => ({ name: f.name, size: f.size || 0, thumb: f.thumb, poster: f.poster })), refs: files.map((f) => f.ref), picked: files, made: Promise.all(files.map((f) => f.making)) };
    clearTimeout(ahead);
    past = null;
    follow = true;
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
    take(await call('chat_messages', { conn, room: id }));
    // Who has just written is no longer typing.
    for (const m of msgs) if (m.seq > had && typing.has(m.from)) { clearTimeout(typing.get(m.from)); typing.delete(m.from); drawTyping(); }
  }
  let loading = false;
  async function older() {
    if (past) return turnPage('older');
    if (loading || !more || !usable()) return;
    loading = true;
    try { take(await call('chat_older', { conn, room: id })); draw(); } catch (e) { ChatHost.toast(errText(e)); }
    loading = false;
  }

  const onScreen = () => !closed && !Use.away && el.isConnected && document.visibilityState === 'visible' && (ChatHost.touch || document.hasFocus());
  function markRead() {
    const last = msgs[msgs.length - 1]?.seq || 0;
    if (!room || !onScreen() || past?.newer || !atEnd() || !usable() || last <= Math.max(room.read, sentRead)) return;
    sentRead = last;
    call('chat_read', { conn, room: id, seq: last }).catch(() => { sentRead = 0; });
  }
  const look = () => { ChatHost.viewing(onScreen() ? conn : '', onScreen() ? id : ''); markRead(); };

  log.addEventListener('scroll', () => {
    if (!log.clientHeight) return; // not on screen
    const end = atEnd();
    // Moved away from the end by the user, or only by a change of the layout?
    if (end) { follow = !past?.newer; laid = sizes(); } else if (follow && laid !== sizes()) return stick(); else follow = false;
    jump.hidden = end && !past?.newer;
    if (end) markRead();
    if (!follow && log.scrollTop < 80) older();
    if (past?.newer && log.scrollHeight - log.scrollTop - log.clientHeight < 200) turnPage('newer');
  });
  ta.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && !e.shiftKey && !composing(e) && !ChatHost.touch) { e.preventDefault(); submit(); }
    if (e.key === 'Escape' && ref) { e.stopPropagation(); ref = null; drawRef(); }
  });
  el.addEventListener('keydown', (e) => { if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'f' && !el.querySelector('.look')) { e.preventDefault(); e.stopPropagation(); openSearch(at); } });
  // Also without the cursor in the text, if the room is what is in front.
  const paste = (e) => {
    if (!el.isConnected || (e.target !== ta && (ChatHost.touch || e.target.closest?.('input, textarea') || el.querySelector('.look') || document.querySelector('.scrim')))) return;
    onPaste(e, async (list) => { try { addFiles(await ChatHost.takeFiles(list)); } catch (x) { ChatHost.toast(errText(x)); } }, ChatHost.pasteNative && (async () => addFiles(await ChatHost.pasteNative())));
  };
  document.addEventListener('paste', paste);
  window.addEventListener('focus', look);
  window.addEventListener('blur', look);
  const seen = () => { if (follow && document.visibilityState === 'visible') stick(); look(); };
  document.addEventListener('visibilitychange', seen);
  // Away: as if the room were not on screen. Back: what came meanwhile is read.
  Use.watchers.add(look);
  // Opening the keyboard or resizing keeps the newest message in view.
  let wide = 0;
  const ro = new ResizeObserver(() => { if (wide !== log.clientWidth) { wide = log.clientWidth; placeTimes(); } if (follow) stick(); });
  ro.observe(log);

  /** The page calls this after reloading `Chat`. */
  async function refresh() {
    room = Chat.room(conn, id) || room;
    if (usable() && was === false) failed.clear();
    was = !!usable();
    if (loaded) await reload().catch(() => {});
    else await open();
    drawHead();
    draw();
    markRead();
  }
  async function open() {
    try { take(await call('chat_open', { conn, room: id })); loaded = true; error = ''; } catch (e) {
      // Offline: what is on this device.
      try { await reload(); } catch { /* the room is gone */ }
      if (!loaded) error = errText(e);
    }
  }
  const un = [
    listen('chat-typing', ({ payload: p }) => {
      // Not what I write on another device.
      if (p.conn !== conn || p.room !== id || !room || p.account === room.me) return;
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
    const who = room.members.filter((m) => typing.has(m.account));
    const names = who.map(memberName);
    const said = names.length ? `${names.slice(0, 3).join(', ')}님이 입력 중` : '';
    if (typingEl.dataset.said === said) return;
    typingEl.dataset.said = said;
    const end = atEnd();
    if (!said) { typingEl.remove(); put(typingEl); if (end) stick(); return; }
    typingEl.setAttribute('aria-label', said);
    put(typingEl, h('div', { class: 'face' }, avatar(names[0])), h('div', { class: 'stack' }, room.kind === 'group' && h('div', { class: 'name cut' }, names.slice(0, 3).join(', ')),
      h('div', { class: 'bubble dots', 'aria-hidden': 'true' }, h('i'), h('i'), h('i'))));
    if (!typingEl.isConnected && !held) log.append(typingEl);
    if (end) stick();
  }

  const unwatch = Theme.watch(() => { drawHead(); if (follow && el.isConnected) stick(); });
  drawFiles();
  const ready = open().then(() => { drawHead(); draw(); if (follow) stick(); look(); });
  requestAnimationFrame(grow);
  return {
    el, conn, id, refresh, addFiles, latest, goTo: async (mid) => { await ready; return goTo(mid); },
    focus: () => { if (!ChatHost.touch) ta.focus(); look(); },
    close: () => {
      closed = true;
      unwatch();
      ro.disconnect();
      un.forEach((p) => p.then((f) => f()));
      document.removeEventListener('paste', paste);
      window.removeEventListener('focus', look);
      window.removeEventListener('blur', look);
      document.removeEventListener('visibilitychange', seen);
      Use.watchers.delete(look);
      clearTimeout(ahead);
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
    // Hundreds of people are found by typing, not by scrolling.
    put(box, shown.length ? shown.slice(0, 100).map((p) => {
      const cb = h('input', { type: 'checkbox', checked: sel.has(p.account), onchange: () => { cb.checked ? sel.add(p.account) : sel.delete(p.account); onchange?.(); } });
      return h('label', { class: 'row' }, cb, avatar(p.name, p.state, 'sm'), h('span', { class: 'cut' }, p.name), p.username && h('span', { class: 'mu cut' }, `@${p.username}`), p.lan && h('span', { class: 'tag lan' }, 'LAN'));
    }) : h('div', { class: 'mu none' }, '찾는 사람이 없습니다'), shown.length > 100 && h('div', { class: 'mu none' }, `${shown.length - 100}명 더 있습니다. 이름으로 검색하세요`));
  };
  draw();
  return h('div', { class: 'picker' }, q, box);
}

/** Asks for people and opens a room with them. */
function newChat(open, { conn, members = [], name = '' } = {}) {
  const usable = Chat.usable().filter((c) => c.online);
  const near = ChatHost.lan ? ChatHost.contacts(LAN).map((c) => ({ ...c, lan: true })) : [];
  if (!usable.length && !near.length) return ChatHost.toast(Chat.status.length ? '채팅을 쓸 수 있는 서버에 연결되어 있지 않습니다' : '채팅할 사람이 없습니다. 릴레이 서버에 연결하거나 같은 네트워크에서 상대가 앱을 켜야 합니다');
  let cur = usable.find((c) => c.id === conn) || usable[0];
  const sel = new Set(members);
  const nameEl = h('input', { value: name, maxlength: 80, placeholder: '비워 두면 참여자 이름으로 표시' });
  const nameRow = h('label', { class: 'f' }, '채팅방 이름', nameEl);
  const body = h('div', { class: 'form' });
  const sync = () => { nameRow.hidden = sel.size < 2; };
  const draw = () => {
    put(body,
      usable.length > 1 && h('label', { class: 'f' }, '서버', h('select', { onchange: (e) => { cur = usable[e.target.selectedIndex]; sel.clear(); draw(); } }, usable.map((c) => h('option', { selected: c === cur }, c.label)))),
      nameRow, peoplePicker([...(cur ? ChatHost.contacts(cur.id).filter((c) => !c.me) : []), ...near], sel, sync),
      cur && h('button', { type: 'button', class: 'link self', onclick: async () => { await close(); start([]); } }, '나와의 채팅 열기'));
    sync();
  };
  const start = async (list) => {
    const lan = list.find((a) => near.some((n) => n.account === a));
    const c = lan ? LAN : cur.id;
    try { open(c, await call('chat_create', { conn: c, members: list, name: list.length > 1 ? nameEl.value.trim() : '', direct: list.length < 2 && !name })); } catch (e) { ChatHost.toast(errText(e)); }
  };
  draw();
  const close = ChatHost.dialog('새 채팅', body, { ok: '채팅 시작', onok: () => {
    if (!sel.size) { ChatHost.toast('대화할 사람을 고르세요'); return false; }
    if (sel.size > 1 && [...sel].some((a) => near.some((n) => n.account === a))) { ChatHost.toast('LAN 표시가 있는 사람과는 1:1 채팅만 할 수 있습니다'); return false; }
    start([...sel]);
  } });
}

async function directChat(conn, account, open) {
  try { open(conn, await call('chat_create', { conn, members: [account], name: '', direct: true })); } catch (e) { ChatHost.toast(errText(e)); }
}

/** What can be done with a room: [icon, label, action, class] or null for a line. */
function roomMenu(r, { pop } = {}) {
  const at = { conn: r.conn, room: r.id };
  const run = (p) => p.catch((e) => ChatHost.toast(errText(e)));
  const shared = r.kind === 'group';
  const rename = () => {
    const i = h('input', { value: r.name, maxlength: 80, placeholder: shared ? '참여자 이름으로 표시' : memberName(others(r)[0] || r.members[0]) });
    ChatHost.dialog('채팅방 이름 설정', h('div', { class: 'form' }, i, h('p', { class: 'mu' }, shared ? '참여자 모두에게 바뀐 이름이 보입니다.' : '나에게만 보이는 이름입니다. 비우면 원래 이름으로 돌아갑니다.')), { ok: '저장', onok: () => { run(call(shared ? 'chat_rename' : 'chat_alias', { ...at, name: i.value })); } });
    i.focus();
  };
  const leave = () => ChatHost.dialog('채팅방 나가기', h('p', {}, '참여자에서 빠지고, 이 채팅방의 대화를 더 볼 수 없습니다. 다른 사람의 초대로만 다시 들어올 수 있습니다.'), { ok: '나가기', danger: true, onok: () => { run(call('chat_leave', at)); } });
  const remove = () => {
    const radio = (v, label, small, on) => h('label', { class: 'check' }, h('input', { type: 'radio', name: 'where', value: v, checked: on }), h('span', {}, label, h('small', {}, small)));
    const body = h('div', { class: 'form' }, r.conn === LAN ? h('p', {}, '이 컴퓨터에 저장된 대화를 지웁니다. 되돌릴 수 없습니다.')
      : [radio('here', '이 기기에서만', '내 다른 기기에는 대화가 남습니다', true), radio('all', '내 모든 기기에서', '이 계정에 연결된 기기 전부에서 지웁니다. 되돌릴 수 없습니다')],
    h('p', { class: 'mu' }, '상대방의 대화는 지워지지 않습니다. 새 메시지가 오면 채팅방이 다시 나타납니다.'));
    ChatHost.dialog('채팅방 삭제하기', body, { ok: '삭제', danger: true, onok: () => { run(call('chat_clear', { ...at, everywhere: body.querySelector('input:checked')?.value === 'all' })); } });
  };
  return [
    pop && ['pop', '새 창에서 열기', pop],
    r.unread > 0 && ['check', '읽음 처리', () => run(call('chat_read', { ...at, seq: r.rev }))],
    [r.muted ? 'bell' : 'mute', r.muted ? '알림 켜기' : '알림 끄기', () => run(call('chat_mute', { ...at, on: !r.muted }))],
    null,
    ['pen', '채팅방 이름 설정', rename],
    null,
    shared && ['exit', '채팅방 나가기', leave, 'danger'],
    ['trash', '채팅방 삭제하기', remove, 'danger'],
  ].filter((x) => x || x === null);
}

/** Changes what the account is called in chats and lists. */
function accountName(conn, now) {
  const i = h('input', { value: now || '', maxlength: 64, placeholder: '기기 이름에서 자동으로 정함' });
  ChatHost.dialog('계정 이름', h('div', { class: 'form' }, i, h('p', { class: 'mu' }, '채팅과 사용자 목록에서 모든 사람에게 보이는 이름입니다. 어느 기기를 쓰든 같습니다. 쪽지에는 지금처럼 기기 이름이 보입니다.')), { ok: '저장', onok: () => {
    invoke('chat_account_name', { conn, name: i.value }).then(() => ChatHost.toast('계정 이름을 바꿨습니다'), (e) => ChatHost.toast(errText(e)));
  } });
  i.focus();
}

/** Members and settings of a room. */
function roomInfo(conn, id, { search, media } = {}) {
  const r = Chat.room(conn, id);
  if (!r) return;
  const run = (p) => p.catch((e) => ChatHost.toast(errText(e)));
  const known = ChatHost.contacts(conn);
  const act = (icon, label, f, cls = '') => h('button', { type: 'button', class: cls, onclick: async () => { await close(); f(); } }, ic(icon, 17), label);
  const invite = () => {
    const sel = new Set();
    const list = known.filter((c) => !c.me && !r.members.some((m) => m.account === c.account));
    ChatHost.dialog('대화 상대 초대', h('div', { class: 'form' }, h('p', { class: 'mu' }, '초대한 사람은 이전 대화도 모두 볼 수 있습니다.'), peoplePicker(list, sel)), { ok: '초대', onok: () => {
      if (!sel.size) return false;
      run(call('chat_invite', { conn, room: id, members: [...sel] }));
    } });
  };
  const close = ChatHost.dialog(roomTitle(r), h('div', { class: 'info' },
    h('div', { class: 'menu' },
      media && act('image', '이미지, 비디오, 링크', media), search && act('search', '대화 검색', search),
      r.kind === 'group' && act('invite', '대화 상대 초대', invite), roomMenu(r).filter(Boolean).map(([i, t, f, c]) => act(i, t, f, c))),
    h('div', { class: 'sec' }, `참여자 ${r.members.length}명`),
    h('div', { class: 'picklist' }, r.members.map((m) => h('div', { class: 'row' }, avatar(memberName(m), known.find((c) => c.account === m.account)?.state || (m.account === r.me ? 'online' : 'off'), 'sm'),
      h('span', { class: 'cut' }, memberName(m)), m.account === r.me ? h('span', { class: 'mu' }, '나') : m.username && h('span', { class: 'mu cut' }, `@${m.username}`))))), {});
}
