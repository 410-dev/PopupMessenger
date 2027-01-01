// A stand-in for the app behind the desktop pages: made-up people, chats and notes.
// Runs in the page before its scripts; `window.__MOCK` may override parts of it.
(() => {
  const M = 60000, H = 60 * M, now = Date.now();
  const opt = window.__MOCK || {};
  const C = 'c1';
  const dev = (id, name, host, state, account, username = '', extra = {}) => ({ id, name, display: name, host, ip: state === 'both' || state === 'lan' ? `192.168.0.${20 + id.length}` : '릴레이', online: !['off', 'hold'].includes(state), status: state === 'dnd' ? 'dnd' : 'online', state, reach: state !== 'off', account, username, conn: account ? C : '', mine: account === 'me', count: 0, ...extra });
  const peers = opt.empty ? [] : [
    dev('d-me2', '송호영', '작업실 iMac', 'both', 'me', 'hysong'), dev('d-me3', '송호영', 'Pixel 9', 'hold', 'me', 'hysong'), dev('d-me4', '송호영', '거실 노트북', 'off', 'me', 'hysong'), dev('d-me5', '송호영', 'ThinkPad X1', 'relay', 'me', 'hysong'),
    dev('k1', '김철수', 'DEV-PC-01', 'both', 'kim', 'cskim'), dev('k2', '김철수', 'Galaxy S26', 'relay', 'kim', 'cskim'),
    dev('l1', '이영희', 'DESIGN-02', 'dnd', 'lee', 'yhlee'), dev('p1', '박지훈', '', 'hold', 'park', 'jihoon.park'),
    dev('c1x', '최수진', 'MKT-07', 'relay', 'choi', 'sjchoi'), dev('j1', '정민우', '', 'off', 'jung', 'mwjung'),
    dev('w1', '회의실-3층-프로젝터-연결용-컴퓨터', 'MEETING-ROOM-3F', 'lan', ''), dev('x1', 'guest', 'OLD-PC', 'off', ''),
  ];
  const P = (account, name, username, state, devices) => ({ conn: C, label: '에스에스케이 · 사내 릴레이', account, me: account === 'me', name, username, state, devices });
  const people = opt.empty ? [] : [P('me', '송호영', 'hysong', 'relay', ['d-me2', 'd-me3', 'd-me4', 'd-me5']), P('kim', '김철수', 'cskim', 'relay', ['k1', 'k2']), P('lee', '이영희', 'yhlee', 'dnd', ['l1']), P('park', '박지훈', 'jihoon.park', 'off', ['p1']), P('choi', '최수진', 'sjchoi', 'relay', ['c1x']), P('jung', '정민우', 'mwjung', 'off', ['j1']), P('new', '한서연', 'syhan', 'off', [])];
  // A relay with very many people.
  for (let i = 0; i < (opt.crowd || 0); i++) {
    peers.push(dev(`z${i}`, `사원 ${i}`, '', i % 3 ? 'relay' : 'hold', `z${i}`, `user${i}`));
    people.push(P(`z${i}`, `사원 ${i}`, `user${i}`, 'relay', [`z${i}`]));
  }
  const mem = (a, read) => { const p = people.find((x) => x.account === a) || {}; return { account: a, name: p.name, username: p.username, read }; };
  const png = 'data:image/svg+xml;utf8,' + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="640" height="400"><rect width="640" height="400" fill="#dbe7ff"/><circle cx="470" cy="130" r="60" fill="#ffd166"/><path d="M0 330 180 170 320 300 430 210 640 360V400H0Z" fill="#3b7dd8"/></svg>');
  let seq = 0;
  const msg = (from, ago, text, x = {}) => ({ id: `m${String(++seq).padStart(7, '0')}`, seq, rev: seq, kind: 'msg', from, from_name: (people.find((p) => p.account === from) || {}).name, ts: now - ago, text, files: [], files_expired: false, reply: null, deleted: false, sys: '', names: [], locked: false, ...x });
  const team = [
    msg('kim', 27 * H, '', { kind: 'sys', sys: 'create', names: ['송호영', '이영희', '박지훈'] }),
    msg('kim', 27 * H - M, '안녕하세요, 배포 준비 방입니다.'), msg('kim', 27 * H - M, '일정은 여기서 정리할게요 🙂'),
    msg('lee', 26 * H, '시안 올립니다', { files: [{ name: '메인화면-시안.png', size: 482113 }] }),
    msg('me', 3 * H, '확인했습니다. 버튼 간격만 조금 넓혀 주세요. 그리고 https://example.com/very/long/path/that/keeps/going/and/going?with=query&and=more 이 문서도 같이 봐 주시면 좋겠습니다.'),
    msg('lee', 170 * M, '넵 반영하겠습니다', { reply: { id: 'm0000005', name: '송호영', text: '확인했습니다. 버튼 간격만 조금 넓혀 주세요. 그리고 https://example.com/very/long' } }),
    msg('park', 160 * M, '', { deleted: true }),
    msg('kim', 50 * M, '빌드 로그와 체크리스트입니다', { files: [{ name: 'build-2026-12-23-release-candidate-final-really-final.log', size: 93112 }, { name: '체크리스트.xlsx', size: 18211 }] }),
    msg('kim', 49 * M, '', { locked: true }),
    msg('me', 12 * M, '좋아요!'), msg('me', 12 * M, '30분 뒤에 배포 시작합니다.'),
    msg('kim', 2 * M, '네, 준비됐습니다.'),
  ];
  const solo = [msg('choi', 5 * H, '내일 회의 자료 부탁드려요'), msg('me', 4 * H, '오후까지 드릴게요')];
  const own = [msg('me', 90 * M, '주차 B2-114')];
  const near = [msg('w1', 26 * M, '회의실 예약 바뀌었나요?', { from_name: 'MEETING' }), msg('me', 25 * M, '네, 3시로 옮겼습니다')];
  // Many messages, pictures sent together, a link with its preview and a video.
  const jpg = (w, h, a, b) => { const c = document.createElement('canvas'); c.width = w; c.height = h; const g = c.getContext('2d'); const l = g.createLinearGradient(0, 0, w, h); l.addColorStop(0, a); l.addColorStop(1, b); g.fillStyle = l; g.fillRect(0, 0, w, h); return c.toDataURL('image/jpeg', 0.6); };
  const shots = (n) => Array.from({ length: n }, (_, i) => ({ name: `IMG_${100 + i}.jpg`, size: 220000 }));
  const album = [
    ...Array.from({ length: 40 }, (_, i) => msg(i % 4 ? 'choi' : 'me', (90 - i) * 24 * H, i % 5 === 4 ? '회의 내용입니다\n- 하나\n- 둘\n- 셋' : `지난 이야기 ${i}`, i % 6 === 0 ? { files: shots(1 + (i % 5)) } : {})),
    msg('choi', 3 * H, '', { files: shots(2) }), msg('me', 170 * M, '현장 사진입니다', { files: shots(5) }), msg('choi', 160 * M, '', { files: shots(4) }), msg('choi', 150 * M, '', { files: shots(7) }),
    msg('choi', 100 * M, '', { files: [{ name: '시연-영상.mp4', size: 18400000, poster: jpg(480, 270, '#2b3a67', '#e07a5f') }, { name: '원본.mov', size: 99400000 }] }),
    msg('choi', 50 * M, '이 글 읽어 보세요 https://example.com/articles/2026', { preview: { url: 'https://example.com/articles/2026', title: '작은 팀이 메신저를 직접 만들어 쓰는 이유와 그 과정에서 배운 것들', desc: '외부 서비스를 쓰지 않고 사내 메신저를 만들면서 겪은 일을 정리했습니다. 설계, 배포, 운영까지.', site: 'Example 매거진', image: jpg(640, 336, '#0a6cff', '#5e4dff'), w: 640, h: 336 } }),
    msg('me', 40 * M, 'https://docs.example.com/guide', { preview: { url: 'https://docs.example.com/guide', title: '사용 설명서', desc: '처음 쓰는 사람을 위한 안내', site: 'docs.example.com', image: jpg(200, 200, '#30d158', '#0a84ff'), w: 200, h: 200 } }),
    msg('me', 30 * M, '첫째 줄\n둘째 줄\n셋째 줄\n넷째 줄\n다섯째 줄'), msg('me', 30 * M, '한 줄'),
  ];
  const store = { team, solo, own, near, album };
  const room = (id, kind, name, members, x = {}) => { const l = store[id]; const last = l[l.length - 1]; return { id, conn: C, kind, name, members, me: 'me', rev: last.rev, read: last.seq, unread: 0, muted: false, epoch: 0, rekey: false, last, ts: last.ts, created: now, created_by: 'me', ...x }; };
  const rooms = opt.empty || opt.norelay ? [] : [
    room('team', 'group', '배포 준비', [mem('me', 11), mem('kim', 12), mem('lee', 9), mem('park', 4)], { unread: 3, read: 9 }),
    room('own', 'direct', '', [mem('me', 99)]), opt.album && room('album', 'direct', '', [mem('me', 999), mem('choi', 999)]), room('solo', 'direct', '', [mem('me', 14), mem('choi', 13)], { muted: true, unread: 120 }),
  ].filter(Boolean);
  const note = (id, from_id, from_name, ago, text, x = {}) => ({ id, from_id, from_name, from_ip: '192.168.0.21', text, files: [], ts: now - ago, read: true, via: 'lan', from_address: '', note: '', group: null, ...x });
  const inbox = opt.empty ? [] : [
    note('n1', 'k1', '김철수', 8 * M, '점심 뭐 먹을까요?\n저는 국밥이요.', { read: false }),
    note('n2', 'l1', '이영희', 2 * H, '첨부한 견적서 확인 부탁드립니다.\n\n- 1안: 기존 구성 유지\n- 2안: 서버 2대 추가\n\n자세한 내용은 https://example.com/quote/2026-12 를 봐 주세요.', { via: 'relay', from_ip: '릴레이', files: [{ name: '견적서_2026-12_최종.pdf', size: 1820331, path: '/tmp/a.pdf' }], group: { name: '개발팀', members: [{ id: 'self', name: '송호영' }, { id: 'k1', name: '김철수' }, { id: 'p1', name: '박지훈' }] } }),
    note('n3', 'ann:1@beta:relay.example.com', 'Ann Lee', 30 * H, 'Hello from another tenancy', { via: 'relay', from_ip: '릴레이', from_address: 'ann:1@beta:relay.example.com' }),
    note('n4', 'p1', '박지훈', 50 * H, '', { via: 'relay', from_ip: '릴레이', note: '첨부파일은 릴레이 서버 보관 기간이 지나 삭제되었습니다' }),
  ];
  const r = (id, name, ok = true, via = 'lan', error = '') => ({ id, name, ok, via, error });
  const sent = opt.empty ? [] : [
    { id: 's1', to: [r('k1', '김철수'), r('p1', '박지훈', true, 'stored'), r('j1', '정민우', false, '', '오프라인')], text: '오늘 6시에 서버 점검합니다.', files: [], ts: now - 40 * M, group: '개발팀' },
    { id: 's2', to: [r('c1x', '최수진', true, 'relay')], text: '자료 보냅니다', files: [{ name: 'report.zip', size: 88123911, path: '/tmp/report.zip' }], ts: now - 26 * H, group: null },
  ];
  const mv = (id) => { const p = peers.find((x) => x.id === id); return { id, display: p.display, online: p.online, status: p.status, relay: false, username: p.username, state: p.state }; };
  const groups = opt.empty ? [] : [{ id: 'g1', name: '개발팀', reveal: true, members: ['k1', 'k2', 'l1', 'p1', 'j1'].map(mv), online: 3 }, { id: 'g2', name: '회의실 장비', reveal: false, members: ['w1'].map(mv), online: 1 }];
  const policy = { auth: 'password', registration: 'approval', max_devices: 3, relay_max_files: 10, relay_max_file_size: 104857600, encryption: opt.e2ee ? 'e2ee' : 'tls', retention_hours: { text: 168, files: 24 }, chat: { enabled: true, text_days: 0, files_days: 30 }, contacts: 'all' };
  const settings = { id: 'self', name: '송호영', name_custom: true, show_host: true, notify: true, note_notify: false, autostart: true, max_files: 10, max_file_gb: 10, download_dir: '/home/user/Downloads/PopupMessenger', extra_hosts: '', scan_span: 10, context_menu: true, signature: '송호영 드림', perf_mode: false, status: 'online', auto_online: true, split_folders: true, dblclick: 'note', start_tab: 'people', show_mine: true, show_recent: true, recent_max: 5, people_order: 'lan', people_max: 100, main_size: null, ...(opt.settings || {}) };
  const none = opt.empty || opt.norelay;
  const conn = { id: C, state: 'online', message: '', url: 'https://relay.example.com', tls: true, fingerprint: 'ab12'.repeat(16), server_name: '사내 릴레이', server_version: '1.261223.02', domain: 'relay.example.com', tenancy: 'ssk', tenancy_name: '에스에스케이', username: 'hysong', account: '9f00aa11bb22cc33', address: 'hysong:0123456789abcdef@ssk:relay.example.com', policy, contacts: 6, departments: 1, my_key: 'aabbccdd00112233', key_changed: opt.keys ? [{ device: 'k2', name: '김철수', fingerprint: 'deadbeef00112233' }] : [], hold: 'allow' };
  if (opt.theme) { localStorage.setItem('pm.theme', opt.theme); } else localStorage.clear();
  let near0 = opt.near || 25; // messages of a room loaded so far
  window.__say = (room, from, text, x) => { store[room].push(msg(from, 0, text, x)); const r = rooms.find((y) => y.id === room); r.last = store[room].at(-1); r.rev = r.last.seq; window.__emit('chat', { conn: C, room }); return r.last.seq; };
  const calls = (window.__calls = []);
  const on = {};
  window.__emit = (e, payload) => (on[e] || []).forEach((f) => f({ payload }));
  const api = {
    peers: () => peers, people: () => people, groups: () => groups, departments: () => (none ? [] : [{ conn: C, label: conn.server_name, id: 'dev', name: '개발본부', people: 4, members: ['k1', 'k2', 'l1'], address: '*@dev:ssk:relay.example.com' }]),
    inbox: () => inbox, sent_list: () => sent, get_message: ({ id }) => inbox.find((m) => m.id === id), get_sent: ({ id }) => sent.find((m) => m.id === id),
    get_settings: () => settings, save_settings: ({ s }) => { Object.assign(settings, s); }, set_status: ({ status }) => { settings.status = status; }, me: () => ({ meta: { id: 'self', free_space: 3.1e11, max_file_size: 1.07e10 }, port: 55000, os: opt.os || 'macos', version: '0.3.0', gpu: { choice: !!opt.gpu, active: false } }),
    chat_rooms: () => rooms, chat_status: () => (none ? [] : [{ id: C, label: '에스에스케이 · 사내 릴레이', online: !opt.down, chat: true, me: 'me', e2ee: !!opt.e2ee }]),
    chat_open: ({ room }) => ({ msgs: store[room].slice(-near0), more: store[room].length > near0, loaded: true }), chat_messages: ({ room }) => ({ msgs: store[room].slice(-near0), more: store[room].length > near0, loaded: true }),
    chat_older: ({ room }) => { near0 += 20; return api.chat_open({ room }); },
    lan_chat_rooms: () => (opt.empty ? [] : [{ ...room('near', 'direct', '', [mem('me', 99), { account: 'w1', name: '회의실-3층-프로젝터-연결용-컴퓨터', username: '', read: 99 }]), conn: 'lan', hidden: false }]),
    lan_chat_open: ({ room }) => ({ msgs: store[room], more: false, loaded: true }), lan_chat_messages: ({ room }) => ({ msgs: store[room], more: false, loaded: true }),
    chat_picture: () => { if (opt.nopic) throw '연결이 끊어졌습니다'; return png; }, file_thumb: () => png, chat_create: () => 'solo',
    chat_send: ({ msg: m }) => { if (opt.sendfail) throw '릴레이 서버에 연결되어 있지 않습니다'; store[m.room].push(msg('me', 0, m.text, { id: m.id, reply: m.reply })); },
    update_status: () => ({ phase: '', current: '0.5.0', version: '', notes: '', from: '', done: 0, total: 0, checked: now - 40 * M, error: '', blocked: [], manual: false, fixed: false, failed: false, sources: none ? [] : [{ id: C, label: '에스에스케이 · 사내 릴레이', has: true }, { id: 'c2', label: '다른 조직 · 오래된 릴레이', has: false }], ...(opt.update || {}) }), update_check: () => {}, update_install: () => {}, unsent: () => {},
    used: () => opt.away || 180000, chat_link_ahead: () => {}, video_open: () => {}, paste_open: ({ name }) => `/tmp/pasted/${calls.length}/${name}`, paste_write: () => {}, paste_drop: () => {}, paste_native: () => (opt.native ? ['/tmp/pasted/native.png'] : []), chat_save_all: () => '/home/user/Downloads/PopupMessenger',
    chat_search: ({ room, q }) => Object.entries(store).filter(([r]) => r !== 'near' && (!room || r === room) && rooms.some((x) => x.id === r)).flatMap(([r, l]) => l.filter((m) => q.toLowerCase().split(/\s+/).every((w) => `${m.text} ${m.files.map((f) => f.name)}`.toLowerCase().includes(w))).map((m) => ({ conn: C, room: r, id: m.id, seq: m.seq, ts: m.ts, from: m.from, from_name: m.from_name, text: m.text, files: m.files.map((f) => f.name) }))).sort((a, b) => b.ts - a.ts).slice(0, 60),
    lan_chat_search: () => [],
    chat_around: ({ room, id, seq, before, after }) => { const l = store[room]; const at = id ? l.find((m) => m.id === id).seq : seq; const mid = l.filter((m) => m.seq <= at).length; const from = Math.max(0, mid - before), to = Math.min(l.length, mid + after); return { seq: at, msgs: l.slice(from, to), older: from > 0, newer: to < l.length }; },
    chat_media: ({ room, kind }) => ({ msgs: store[room].filter((m) => (kind === 'link' ? /https?:/.test(m.text) : m.files.some((f) => (kind === 'image' ? /jpg|png/ : /mp4|mov/).test(f.name)))).reverse(), more: false, all: !opt.partial }),
    stat_paths: ({ paths }) => paths.map((p) => ({ path: p, dir: p.endsWith('/'), size: 12345, ok: !p.includes('missing') })),
    pick_files: () => ['/tmp/사진.png', '/tmp/a-really-long-file-name-that-will-not-fit-anywhere-in-the-window.pdf'], name_taken: () => false,
    relay_info: () => ({ device: 'self', conns: none ? [] : [conn] }),
    relay_probe: () => ({ url: conn.url, tls: true, ws: true, fingerprint: conn.fingerprint, trusted: !opt.selfsigned, server: { name: conn.server_name, version: conn.server_version }, policy, tenancy: { id: 'ssk', name: '에스에스케이', sso: true }, features: ['tenancy'] }),
    relay_sso: () => ({ url: 'https://relay.example.com/sso/login?app=x', code: 'k7mq-x2vd-9hpt', poll: 'p', expires: now + 6e5 }), relay_sso_wait: () => new Promise(() => {}),
    relay_join: () => ({ state: 'online' }), relay_resolve: () => ({ people: [{ name: 'Ann' }], label: 'beta' }), send_message: () => [{ to: 'k1', name: '김철수', ok: false, error: '전송 중 연결이 끊어졌습니다' }],
    ...(opt.api || {}),
  };
  window.__TAURI__ = {
    core: { convertFileSrc: (p) => p, invoke: async (c, a) => { calls.push([c, a]); return structuredClone(await api[c]?.(a || {})); } },
    event: { listen: async (e, f) => { (on[e] = on[e] || []).push(f); return () => { on[e] = on[e].filter((x) => x !== f); }; } },
    window: { getCurrentWindow: () => ({ close: () => calls.push(['close']), show: async () => {}, setFocus: async () => {}, setTitle: (t) => calls.push(['title', t]) }) },
    webview: { getCurrentWebview: () => ({ onDragDropEvent: () => {} }) },
  };
})();
