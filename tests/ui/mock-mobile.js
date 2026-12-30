// The same made-up world as mock.js, answered the way the mobile app does.
(() => {
  const opt = window.__MOCK || {};
  const T0 = window.__TAURI__;
  const desk = T0.core.invoke;
  const calls = window.__calls;
  const st = (s) => ({ both: 'online', lan: 'online', relay: 'online' }[s] || s);
  const settings = { id: 'self', name: '송호영', status: 'online', popup: true, max_files: 10, max_file_mb: 1024, signature: '송호영 드림', tap: 'note', start_tab: 'people', ...(opt.settings || {}) };
  const relay = async () => {
    const r = await desk('relay_info');
    const list = r.conns.map((c) => ({ ...c, label: c.tenancy_name, features: ['chat'], push: [], ...(opt.conn || {}) }));
    return { linked: !opt.setup, state: list[0]?.state || 'connecting', device: 'self', connections: opt.setup ? [] : list };
  };
  const contacts = async () => {
    const [peers, people] = await Promise.all([desk('peers'), desk('people')]);
    return people.map((p) => {
      const devices = p.devices.map((id) => peers.find((x) => x.id === id)).map((d) => ({ id: d.id, name: d.name, host: d.host, state: st(d.state), key_changed: false }));
      const states = devices.map((d) => d.state);
      return { ...p, conn_label: p.label, name: p.me ? '내 다른 기기' : p.name, devices, state: ['online', 'dnd', 'hold'].find((x) => states.includes(x)) || 'off', departments: ['kim', 'lee'].includes(p.account) ? ['dev'] : [], count: 0 };
    }).filter((c) => !c.me || c.devices.length);
  };
  const acc = { k1: 'kim', l1: 'lee', p1: 'park', c1x: 'choi', j1: 'jung' };
  const messages = async () => {
    const [inbox, sent] = await Promise.all([desk('inbox'), desk('sent_list')]);
    return {
      inbox: inbox.map((m) => ({ ...m, conn: 'c1', from: acc[m.from_id] || 'stranger', from_device: m.from_id })),
      sent: sent.map((s) => ({ ...s, to: s.to.map((r) => ({ ...r, conn: 'c1', to: acc[r.id] })) })),
      groups: opt.empty ? [] : [{ id: 'g1', name: '개발팀', members: [{ conn: 'c1', to: 'kim', name: '김철수' }, { conn: 'c1', to: 'lee', name: '이영희' }, { conn: 'c1', to: 'park', name: '박지훈' }] }],
    };
  };
  const api = {
    boot: async () => ({ settings, relay: await relay(), version: '0.3.0', platform: 'Android' }), relay_info: relay, contacts, messages,
    departments: async () => (await desk('departments')).map((d) => ({ conn: 'c1', id: d.id, name: d.name, members: d.people })),
    probe: () => desk('relay_probe'), set_settings: ({ s }) => Object.assign(settings, s), take_launch: () => (opt.share ? { files: [{ token: 't1', name: '회의록 2026-12-23 최종본 (수정).pdf', size: 1231231 }, { token: 't2', name: 'b.png', size: 9 }], text: '' } : {}),
    sso: () => desk('relay_sso'), sso_wait: () => new Promise(() => {}), reply_targets: () => [{ conn: 'c1', to: 'lee', name: '이영희' }],
    send: () => ({ ok: true, to: [{ conn: 'c1', to: 'lee', name: '이영희', ok: true, via: 'relay' }, { conn: 'c1', to: 'jung', name: '정민우', ok: false, error: '받는 사람이 오프라인이고 릴레이 수신을 꺼 두었습니다' }] }),
  };
  T0.core.invoke = async (c, a) => (api[c] ? (calls.push([c, a]), structuredClone(await api[c](a || {}))) : desk(c, a));
})();
