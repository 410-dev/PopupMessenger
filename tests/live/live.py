#!/usr/bin/env python3
"""The real app against real relay servers. Needs an app built with the feature "live-test".

  live.py e2e <app> <relay> [tls|e2ee]       chats, pictures, links, search, presence and push
  live.py compat <app> <relay> <old>...      with older servers, alone and next to the new one
  live.py update <app> <relay> <release dir> [<where the app is installed>]
                                             the app replaces itself with the version in there

No packages needed. Everything runs on this computer under made-up profiles."""
import base64, hashlib, http.server, json, os, pathlib, random, shutil, socket, ssl, struct, subprocess, sys, tempfile, threading, time, urllib.request, zlib

WIN, MAC = os.name == 'nt', sys.platform == 'darwin'
if WIN:
    sys.stdout.reconfigure(encoding='utf-8')
TMP = pathlib.Path(tempfile.mkdtemp(prefix='pm-live-'))
DATA = pathlib.Path(os.environ['APPDATA']) if WIN else pathlib.Path.home() / ('Library/Application Support' if MAC else '.local/share')
PROC, FAILS = [], []
PASS = 'chat-pass-1'


def check(ok, what, info=''):
    print(('  ok   ' if ok else '  FAIL ') + what, '' if ok else repr(info)[:600], flush=True)
    if not ok:
        FAILS.append(what)


def port():
    with socket.socket() as s:
        s.bind(('127.0.0.1', 0))
        return s.getsockname()[1]


# ---------------------------------------------------------------- the server

class Relay:
    def __init__(self, exe, enc='tls', env=None):
        self.port, admin = port(), port()
        self.dir = TMP / f'relay-{self.port}'
        self.p = subprocess.Popen([str(exe)], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, encoding='utf-8', errors='replace',
                                  env={**os.environ, 'DATA_DIR': str(self.dir), 'RELAY_BIND': f'127.0.0.1:{self.port}', 'ADMIN_BIND': f'127.0.0.1:{admin}', **(env or {})})
        PROC.append(self.p)
        self.fp, self.version = '', ''
        for line in self.p.stdout:
            if line.startswith('popup-relay'):
                self.version = line.split()[1]
            if 'SHA-256' in line:
                self.fp = line.split()[-1].replace(':', '').lower()
            if line.startswith('data'):
                break
        threading.Thread(target=self.p.stdout.read, daemon=True).start()
        self.admin, self.cookie = f'http://127.0.0.1:{admin}', ''
        self.api('POST', '/api/setup', {'username': 'root', 'password': 'a-long-password-1'})
        s = self.api('GET', '/api/settings')['settings']
        s['policy'].update(auth='password', registration='open', encryption=enc, contacts='all', max_devices=5)
        self.api('PUT', '/api/settings', s)

    def api(self, method, path, body=None, raw=None):
        r = urllib.request.Request(self.admin + path, method=method, data=raw if raw is not None else json.dumps(body).encode() if body is not None else None,
                                   headers={'X-Relay-Admin': '1', 'X-Relay-Tenancy': 'unmigrated', 'Content-Type': 'application/json', 'Cookie': self.cookie})
        with urllib.request.urlopen(r, timeout=120) as a:
            c = a.headers.get('set-cookie')
            if c:
                self.cookie = c.split(';')[0]
            return json.loads(a.read() or b'{}')


# ---------------------------------------------------------------- the app

class App:
    def __init__(self, exe, name, away=600, **env):
        self.name, self.base = name, TMP / name
        for d in DATA.glob(f'*.profile-{name}'):
            shutil.rmtree(d, ignore_errors=True)
        self.p = subprocess.Popen([str(exe)], stdout=subprocess.DEVNULL, stderr=open(TMP / f'{name}.log', 'w'),
                                  env={**os.environ, 'POPUPMESSENGER_PROFILE': name, 'POPUPMESSENGER_LIVE': str(TMP), 'POPUPMESSENGER_AWAY_SECS': str(away), **env})
        PROC.append(self.p)
        self.until('return !!window.main && !!main.go', 60)
        # Without a window manager (xvfb) no window ever has the focus.
        self.js('document.hasFocus=()=>true; return 1')

    def js(self, code, wait=30):
        out, cmd = self.base.with_suffix('.out'), self.base.with_suffix('.cmd')
        out.unlink(missing_ok=True)
        new = self.base.with_suffix('.w')
        new.write_text(code, encoding='utf-8')
        os.replace(new, cmd)
        end = time.time() + wait
        while time.time() < end:
            if out.exists():
                try:
                    r = json.loads(out.read_text(encoding='utf-8'))
                except (PermissionError, json.JSONDecodeError):
                    continue
                if isinstance(r, str) and r.startswith('ERR '):
                    raise Exception(f'{self.name}: {r}\n{code[:200]}')
                return r
            time.sleep(.03)
        raise Exception(f'{self.name}: no answer to {code[:160]}')

    def until(self, code, wait=20, what=''):
        end = time.time() + wait
        while time.time() < end:
            try:
                r = self.js(code, 5)
            except Exception as e:
                if 'no answer' not in str(e):
                    raise
                r = None
            if r:
                return r
            time.sleep(.25)
        raise Exception(f'{self.name}: never {what or code[:160]}')

    def join(self, relay, user, mode='register', tenancy='unmigrated'):
        before = self.js("return (await invoke('relay_info')).conns.length")
        self.js(f"return await invoke('relay_join',{{url:'127.0.0.1:{relay.port}',tls:true,fingerprint:'{relay.fp}',tenancy:'{tenancy}',mode:'{mode}',user:'{user}',pass:'{PASS}'}})", 60)
        return self.until(f"const c=(await invoke('relay_info')).conns; return c.length>{before} && c[c.length-1].state==='online' && c[c.length-1].id", 40, 'online')

    def use(self):
        self.js("document.dispatchEvent(new KeyboardEvent('keydown',{key:'Shift',bubbles:true})); return 1")


def meet(a, ca, b, cb):
    """A room of the two; returns its id."""
    bob = b.js(f"await Chat.load(); return Chat.status.find(c=>c.id==='{cb}').me")
    a.until(f"await loadPeople(); return D.people.some(p=>p.conn==='{ca}'&&p.account==='{bob}')", 30, 'sees the other')
    return a.js(f"return await invoke('chat_create',{{conn:'{ca}',members:['{bob}'],name:'',direct:true}})")


def say(a, conn, room, text, files=()):
    return a.js(f"const id=newId(); await invoke('chat_send',{{msg:{{conn:'{conn}',room:'{room}',id,text:{json.dumps(text)},files:{json.dumps([str(f) for f in files])},reply:null}}}}); return id", 90)


def link(a, ca, b, cb, room, text, shown):
    """Sends a link until its preview arrives: the site may be slow or refuse once."""
    for n in range(4):
        say(a, ca, room, f'{text} https://github.com/410-dev/PopupMessenger?n={n}')
        try:
            return b.until(shown, 30, 'a preview')
        except Exception:
            if n == 3:
                raise


def texts(b, conn, room):
    return b.js(f"return (await invoke('chat_open',{{conn:'{conn}',room:'{room}'}})).msgs.map(m=>m.text)")


def png(path, w, h, seed):
    raw = b''.join(b'\0' + bytes((x * seed + y) % 256 if c else (x ^ y) % 256 for x in range(w) for c in range(3)) for y in range(h))
    ch = lambda t, d: struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d))
    path.write_bytes(b'\x89PNG\r\n\x1a\n' + ch(b'IHDR', struct.pack('>IIBBBBB', w, h, 8, 2, 0, 0, 0)) + ch(b'IDAT', zlib.compress(raw)) + ch(b'IEND', b''))
    return path


# ---------------------------------------------------------------- e2e

class Google(http.server.BaseHTTPRequestHandler):
    """Takes the pushes instead of Google."""
    got = []

    def do_POST(self):
        b = self.rfile.read(int(self.headers['content-length']))
        r = {'access_token': 'at', 'expires_in': 3600}
        if self.path != '/token':
            self.got.append(json.loads(b)['message']['notification']['body'])
            r = {}
        r = json.dumps(r).encode()
        self.send_response(200)
        self.send_header('content-type', 'application/json')
        self.send_header('content-length', str(len(r)))
        self.end_headers()
        self.wfile.write(r)

    def log_message(self, *a):
        pass


def phone(relay, user, e2ee):
    """Registers a phone for pushes, and leaves."""
    c = ssl.create_default_context()
    c.check_hostname, c.verify_mode = False, ssl.CERT_NONE
    s = c.wrap_socket(socket.create_connection(('127.0.0.1', relay.port)))

    def read(n):
        b = b''
        while len(b) < n:
            b += s.recv(n - len(b))
        return b

    def req(v):
        b = json.dumps({**v, 'rid': 'r'}).encode()
        s.sendall(struct.pack('>I', len(b)) + b)
        while True:
            f = json.loads(read(struct.unpack('>I', read(4))[0]))
            if f.get('rid') == 'r':
                return f
    req({'t': 'hello', 'proto': 1})
    l = req({'t': 'login', 'id': 'phone00000000001', 'device_secret': base64.b64encode(b'x' * 32).decode(), 'user': user, 'pass': PASS,
             'pubkey': base64.b64encode(bytes([9] + [0] * 31)).decode() if e2ee else '', 'profile': {'name': '폰', 'status': 'online'}})
    assert l['t'] == 'login', l
    assert req({'t': 'push_token', 'platform': 'fcm', 'token': 'tok'})['t'] == 'ok'
    req({'t': 'logout'})


def e2e(exe, relay_exe, mode='tls'):
    env, pushes = {}, Google.got
    ossl = shutil.which('openssl') or next((p for p in [r'C:\Program Files\OpenSSL\bin\openssl.exe', r'C:\Program Files\Git\usr\bin\openssl.exe'] if os.path.exists(p)), None)
    if ossl:
        g = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Google)
        threading.Thread(target=g.serve_forever, daemon=True).start()
        at = f'http://127.0.0.1:{g.server_port}'
        pem = subprocess.run([ossl, 'genpkey', '-algorithm', 'RSA', '-pkeyopt', 'rsa_keygen_bits:2048'], capture_output=True, text=True).stdout
        (TMP / 'fcm.json').write_text(json.dumps({'project_id': 'proj', 'client_email': 'a@b', 'token_uri': at + '/token', 'private_key': pem}))
        env = {'PUSH_FCM_KEY': str(TMP / 'fcm.json'), 'PUSH_FCM_API': at}
    r = Relay(relay_exe, mode, env)
    a, b = App(exe, 'liveann'), App(exe, 'livebob', 8)
    ca, cb = a.join(r, 'ann'), b.join(r, 'bob')
    if env:
        phone(r, 'bob', mode == 'e2ee')
    room = meet(a, ca, b, cb)
    bob = b.js('return Chat.status[0].me')
    say(a, ca, room, '첫 메시지')
    b.until(f"await Chat.load(); return !!Chat.room('{cb}','{room}')")
    b.use()
    b.js(f"main.go('chat',{{conn:'{cb}',room:'{room}'}}); return 1")
    time.sleep(2.5)
    read = lambda: a.js(f"await Chat.load(); const r=Chat.room('{ca}','{room}'); return [r.members.find(m=>m.account==='{bob}').read, r.last.seq]")

    print('presence', flush=True)
    b.use(); n = len(pushes); say(a, ca, room, '보고 있나요'); time.sleep(1.5)
    x = read(); check(x[0] == x[1], 'in use: it is read', x); check(len(pushes) == n, 'in use: no push', pushes)
    b.use(); b.js("main.go('people'); return 1"); say(a, ca, room, '다른 탭'); say(a, ca, room, '둘째'); time.sleep(1)
    check(len(pushes) == n, 'in use elsewhere: no push yet', pushes)
    time.sleep(11)
    if env:
        check(pushes[n:] == [('다른 탭\n둘째' if mode == 'tls' else '새 메시지 2개')], 'away: one push with what was held', pushes[n:])
    n = len(pushes)
    b.js("main.go('chat'); return 1"); say(a, ca, room, '자리 비움'); time.sleep(1.5)
    x = read(); check(x[0] < x[1], 'away: not read', x)
    if env:
        check(len(pushes) == n + 1, 'away: pushed at once', pushes[n:])
    b.use(); time.sleep(1.5)
    x = read(); check(x[0] == x[1], 'back: all of it is read', x)

    print('pictures and links', flush=True)
    pics = [png(TMP / f'사진{i}.png', 300, 200, i + 3) for i in range(5)]
    say(a, ca, room, '', pics)
    b.use(); b.until("return document.querySelectorAll('.grid .pic:not(.wait)').length===5", 30, 'five pictures in one block'); check(True, 'five pictures are one block')
    m = b.js(f"return (await invoke('chat_media',{{conn:'{cb}',room:'{room}',kind:'image'}})).msgs[0]")
    d = b.js(f"return await invoke('chat_save_all',{{conn:'{cb}',room:'{room}',id:'{m['id']}',idxs:[0,1,2,3,4]}})")
    got = sorted(hashlib.sha256(p.read_bytes()).hexdigest() for p in pathlib.Path(d).iterdir())
    check(got == sorted(hashlib.sha256(p.read_bytes()).hexdigest() for p in pics), 'saved as they were', got)
    link(a, ca, b, cb, room, '보세요', "const c=document.querySelector('.lcard'); return c && c.nextElementSibling?.textContent.includes('보세요')"); check(True, 'the preview of a link comes after it')
    a.js(f"main.go('chat',{{conn:'{ca}',room:'{room}'}}); return 1"); time.sleep(1)
    a.js("const c=document.createElement('canvas'); c.width=c.height=80; c.getContext('2d').fillRect(0,0,40,40); const b=await new Promise(r=>c.toBlob(r)); const e=new Event('paste',{bubbles:true,cancelable:true}); Object.defineProperty(e,'clipboardData',{value:{files:[new File([b],'image.png',{type:'image/png'})],getData:()=>''}}); document.querySelector('.write textarea').dispatchEvent(e); return 1")
    a.until("return document.querySelector('.fchip img')?.naturalWidth===80", 15); a.js("document.querySelector('.round.go').click(); return 1")
    b.until("return [...document.querySelectorAll('.pic')].some(i=>i.naturalWidth===80)", 20, 'a pasted picture'); check(True, 'a pasted picture is sent')

    print('search', flush=True)
    a.js(f"for(let i=0;i<430;i++) await invoke('chat_send',{{msg:{{conn:'{ca}',room:'{room}',id:newId(),text:i===7?'바늘 하나':`건초 더미 ${{i}}`,files:[],reply:null}}}}); return 1", 180)
    c = App(exe, 'livebobb'); cc = c.join(r, 'bob', 'login')
    c.until("return (await invoke('chat_search',{conn:'',room:'',q:'바늘'})).length===1", 40, 'finds an old message'); check(True, 'a new device finds an old message')
    c.js(f"await Chat.load(); main.go('chat',{{conn:'{cc}',room:'{room}'}}); return 1"); time.sleep(2)
    e = c.js("const l=document.querySelector('.log'); return l.scrollHeight-l.clientHeight-l.scrollTop"); check(e < 3, 'a room opens at the newest message', e)


# ---------------------------------------------------------------- compat

def compat(exe, relay_exe, *old):
    """The newest app with every server that is still around."""
    new = Relay(relay_exe)
    for path in old:
        o = Relay(path)
        print(f'server {o.version}', flush=True)
        a, b = App(exe, 'liveann'), App(exe, 'livebob')
        ten = lambda r: 'unmigrated'
        ca, cb = a.join(o, 'ann', tenancy=ten(o)), b.join(o, 'bob', tenancy=ten(o))
        # Notes: every server has them.
        peer = a.until("await loadPeople(); return D.peers.find(p=>p.account&&!p.mine)?.id", 30, 'sees the other')
        r = a.js(f"return await invoke('send_message',{{job:newId(),to:['{peer}'],text:'쪽지입니다',files:[],group:null,reveal:false}})", 60)
        check(r and all(x['ok'] for x in r), 'a note is sent', r)
        b.until("return (await invoke('inbox')).some(m=>m.text==='쪽지입니다')", 20, 'the note'); check(True, 'and arrives')
        if a.js('await Chat.load(); return Chat.usable().length>0'):
            room = meet(a, ca, b, cb)
            say(a, ca, room, '보세요 https://github.com/410-dev/PopupMessenger', [png(TMP / f'p{i}.png', 60, 40, i + 3) for i in range(3)])
            b.until(f"await Chat.load(); return !!Chat.room('{cb}','{room}')")
            check(any('보세요' in t for t in texts(b, cb, room)), 'a chat with pictures arrives')
            n = b.js(f"const m=(await invoke('chat_open',{{conn:'{cb}',room:'{room}'}})).msgs.pop(); await invoke('chat_read',{{conn:'{cb}',room:'{room}',seq:m.seq}}); return m.files.length")
            check(n == 3, 'all of them', n)
            check(b.js(f"return (await invoke('chat_picture',{{conn:'{cb}',room:'{room}',id:(await invoke('chat_open',{{conn:'{cb}',room:'{room}'}})).msgs.pop().id,idx:2}})).startsWith('data:image/png')"), 'and can be looked at')
            b.until("return (await invoke('chat_search',{conn:'',room:'',q:'보세요'})).length===1", 20, 'search'); check(True, 'search works')
        # Both at once: each has what it can.
        na, nb = a.join(new, f'ann{o.port}'), b.join(new, f'bob{o.port}')
        room = meet(a, na, b, nb)
        link(a, na, b, nb, room, '새 서버에서', f"return (await invoke('chat_open',{{conn:'{nb}',room:'{room}'}})).msgs.some(m=>m.preview)"); check(True, 'next to it, the new server has its new features')
        st = a.js("return (await invoke('relay_info')).conns.map(c=>c.state)"); check(st == ['online', 'online'], 'both stay connected', st)
        for x in (a, b):
            x.p.kill(); x.p.wait()
        o.p.kill()


# ---------------------------------------------------------------- update

def update(exe, relay_exe, release, where=None):
    """Without a profile, as people have it: the app was built with a data folder of its own."""
    release, exe = pathlib.Path(release), pathlib.Path(exe)
    web = http.server.ThreadingHTTPServer(('127.0.0.1', 0), lambda *a: http.server.SimpleHTTPRequestHandler(*a, directory=str(release)))
    web.RequestHandlerClass.log_message = lambda *a: None
    threading.Thread(target=web.serve_forever, daemon=True).start()
    want = json.loads((release / 'updates.json').read_text(encoding='utf-8'))['version']
    relay = Relay(relay_exe, env={'UPDATES_URL': f'http://127.0.0.1:{web.server_port}'})
    env = {**os.environ, 'POPUPMESSENGER_LIVE': str(TMP), 'POPUPMESSENGER_AWAY_SECS': '6'}
    a = App.__new__(App)
    a.name, a.base = 'app', TMP / 'app'
    a.p = subprocess.Popen([str(exe)], env=env, stdout=subprocess.DEVNULL, stderr=open(TMP / 'app.log', 'w'))
    PROC.append(a.p)
    a.until('return !!window.main && !!main.go', 60)
    st = lambda: a.js("return await invoke('update_status')")
    check(not st()['fixed'], 'this copy can be updated', st())
    a.join(relay, 'ann')
    # Something half written is not lost.
    a.js("invoke('unsent',{on:true}); return 1")
    relay.api('POST', '/api/updates/check'); relay.api('POST', '/api/updates/approve')
    a.js("invoke('update_check'); return 1")
    try:
        a.until("return (await invoke('update_status')).phase==='ready'", 90, 'downloaded')
    except Exception:
        print(st()); raise
    check(st()['version'] == want, 'the new version is downloaded', st())
    time.sleep(12)
    check(a.p.poll() is None, 'not installed over something unsent')
    a.js("invoke('unsent',{on:false}); return 1")
    for _ in range(60):
        if a.p.poll() is not None:
            break
        time.sleep(1)
    check(a.p.poll() is not None, 'nobody there: it installs', st() if a.p.poll() is None else '')
    got = ''
    for _ in range(90):
        time.sleep(1)
        got = version(exe, release)
        if got == want and running(exe):
            break
    check(got == want, f'the app is now {want}', got)
    check(running(exe), 'and it runs again')
    stop(exe)


def version(exe, release):
    try:
        if WIN:
            return subprocess.run(['powershell', '-NoProfile', '-Command', f"(Get-Item '{exe}').VersionInfo.ProductVersion"], capture_output=True, text=True).stdout.strip()
        if MAC:
            return subprocess.run(['plutil', '-extract', 'CFBundleShortVersionString', 'raw', str(exe.parents[1] / 'Info.plist')], capture_output=True, text=True).stdout.strip()

        # An AppImage is one file: is it the new one?
        new = json.loads((release / 'updates.json').read_text(encoding='utf-8'))
        return new['version'] if hashlib.sha256(exe.read_bytes()).hexdigest() in [f['sha256'] for f in new['files'].values()] else 'another'
    except OSError:
        return ''


def pids(exe):
    """Processes started as this program, not ones that only mention it (like this one)."""
    out = subprocess.run(['ps', '-axo', 'pid=,command='], capture_output=True, text=True, errors='replace').stdout
    return [int(l.split(None, 1)[0]) for l in out.splitlines() if len(l.split(None, 1)) == 2 and l.split(None, 1)[1].startswith(str(exe))]


def running(exe):
    if WIN:
        return 'popup-messenger.exe' in subprocess.run(['tasklist', '/FI', 'IMAGENAME eq popup-messenger.exe'], capture_output=True, text=True).stdout
    return bool(pids(exe))


def stop(exe):
    if WIN:
        subprocess.run(['taskkill', '/F', '/IM', 'popup-messenger.exe'], capture_output=True)
    else:
        for p in pids(exe):
            os.kill(p, 9)


if __name__ == '__main__':
    what = {'e2e': e2e, 'compat': compat, 'update': update}.get(sys.argv[1] if len(sys.argv) > 1 else '')
    if not what:
        sys.exit(__doc__)
    try:
        what(*sys.argv[2:])
    except Exception as e:
        FAILS.append(str(e))
        print('  FAIL', e, flush=True)
    finally:
        for p in PROC:
            p.kill()
        time.sleep(.5)
        for log in TMP.glob('*.log'):
            t = log.read_text(errors='replace')
            if FAILS and t.strip():
                print(f'--- {log.name}\n{t[-1500:]}')
        for d in DATA.glob('*.profile-live*'):
            shutil.rmtree(d, ignore_errors=True)
        shutil.rmtree(TMP, ignore_errors=True)
    print('passed' if not FAILS else f'FAILED: {len(FAILS)}')
    sys.exit(bool(FAILS))
