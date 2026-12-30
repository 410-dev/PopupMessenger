'use strict';
// Light, dark or OLED black, in the "next" look. Following the system, dark is OLED black.
// Shared by the desktop and mobile pages; runs in <head>, so nothing flashes. Kept in
// this device's web storage: every window of the app sees a change at once.
const Theme = (() => {
  // The look from before 0.4 is still in the style sheets, as a fallback for developers:
  // false brings it back. There is no setting for it.
  const NEXT = true;
  const root = document.documentElement;
  const system = matchMedia('(prefers-color-scheme: dark)');
  const MODES = [['system', '시스템'], ['light', '밝게'], ['dark', '어둡게'], ['oled', 'OLED 블랙']];
  const read = (k) => { try { return localStorage.getItem(k) || ''; } catch { return ''; } };
  const write = (k, v) => { try { localStorage.setItem(k, v); } catch { /* until the app closes */ } };
  const watchers = [];
  const now = { mode: 'system', next: NEXT, dark: false };
  function show() {
    now.dark = now.mode === 'system' ? system.matches : now.mode !== 'light';
    root.dataset.scheme = now.dark ? 'dark' : 'light';
    root.toggleAttribute('data-oled', now.mode === 'oled' || (now.mode === 'system' && now.dark));
    root.toggleAttribute('data-next', now.next);
    watchers.forEach((f) => f(now));
  }
  function load() {
    const m = read('pm.theme');
    now.mode = MODES.some(([k]) => k === m) ? m : 'system';
    show();
  }
  system.addEventListener('change', show);
  window.addEventListener('storage', load);
  load();
  return {
    MODES, now,
    set(mode) { now.mode = mode; write('pm.theme', mode); show(); },
    /** Calls `f` now and after every change. */
    watch(f) { watchers.push(f); f(now); return () => watchers.splice(watchers.indexOf(f), 1); },
  };
})();
