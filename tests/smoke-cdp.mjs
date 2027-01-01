// Checks that the running Windows app drew its main window, over WebView2's debugging
// port, and saves a picture.  node tests/smoke-cdp.mjs <port> <file.png>
import fs from 'node:fs';
const [, , port, file] = process.argv;
// A busy machine takes its time to show the first window.
let page;
for (let i = 0; !page; i++) {
  try { page = (await (await fetch(`http://127.0.0.1:${port}/json`)).json()).find((p) => p.type === 'page'); } catch (e) { if (i === 60) throw e; }
  if (!page) await new Promise((ok) => setTimeout(ok, 1000));
}
await new Promise((ok) => setTimeout(ok, 3000));
const ws = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((ok, no) => { ws.onopen = ok; ws.onerror = no; });
let n = 0;
const call = (method, params = {}) => new Promise((ok) => {
  const id = ++n;
  const on = (m) => { const v = JSON.parse(m.data); if (v.id === id) { ws.removeEventListener('message', on); ok(v.result); } };
  ws.addEventListener('message', on);
  ws.send(JSON.stringify({ id, method, params }));
});
const shot = await call('Page.captureScreenshot');
fs.writeFileSync(file, Buffer.from(shot.data, 'base64'));
const tabs = await call('Runtime.evaluate', { expression: '[...document.querySelectorAll(".tabs button")].map(b=>b.textContent).join()', returnByValue: true });
console.log('tabs:', tabs.result.value);
process.exit(tabs.result.value === '사용자,채팅,쪽지,그룹' ? 0 : 1);
