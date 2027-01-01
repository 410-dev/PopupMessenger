//! New versions of this app, from the relay servers it is connected to (protocol 14).
//!
//! A server only passes on what was published: the list of a release is signed, has the hash
//! of every file, and is checked here against the key built into the app. So it does not
//! matter which server it comes from. With several, the highest version wins; an older one
//! is never installed. A version that could not talk to one of the servers any more waits
//! for the user (`protocols`).
//!
//! It is fetched in the background and installed when nobody is at the app and nothing would
//! be lost, or when the user quits. Packages that need an administrator are only announced.

use crate::relay::{self, Link};
use crate::relay_io::*;
use crate::state::{now_ms, AppState};
use crate::ui;
use minisign_verify::{PublicKey, Signature};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::timeout;

const EVERY: Duration = Duration::from_secs(6 * 3600);
/// A version that did not come up after this many attempts is left to the user.
const TRIES: u32 = 2;
const LIST_MAX: usize = 256 << 10;

type R<T> = Result<T, String>;

#[derive(Clone, Debug, Deserialize)]
struct Manifest {
    version: String,
    #[serde(default)]
    notes: String,
    /// Relay protocols this version speaks.
    #[serde(default)]
    protocols: Vec<u64>,
    files: BTreeMap<String, File>,
}

#[derive(Clone, Debug, Deserialize)]
struct File {
    name: String,
    size: u64,
    sha256: String,
}

/// What the page shows.
#[derive(Clone, Default, Serialize)]
pub struct Status {
    /// "" (nothing new), "checking", "loading", "ready" or "blocked".
    phase: &'static str,
    current: String,
    version: String,
    notes: String,
    /// Which server it comes from.
    from: String,
    done: u64,
    total: u64,
    checked: u64,
    error: String,
    /// Servers that version could not talk to.
    blocked: Vec<String>,
    /// It has to be installed by hand (packages of an administrator).
    manual: bool,
    /// This copy of the app cannot be updated at all.
    fixed: bool,
    /// Installed by itself before and did not come up.
    failed: bool,
}

#[derive(Default)]
pub struct Updater {
    status: Mutex<Status>,
    /// The file that is ready, and its kind.
    ready: Mutex<Option<(PathBuf, &'static str)>>,
    one: tokio::sync::Mutex<()>,
    wake: tokio::sync::Notify,
    /// Windows with something written and not sent.
    unsent: Mutex<HashSet<String>>,
    /// The user wants this version although a server would be lost.
    anyway: Mutex<String>,
}

fn state(app: &AppHandle) -> tauri::State<'_, Updater> {
    app.state::<Updater>()
}

fn show(app: &AppHandle, f: impl FnOnce(&mut Status)) {
    f(&mut state(app).status.lock().unwrap());
    let _ = app.emit("update", ());
}

// ---------------------------------------------------------------- what must not be cut off

static BUSY: AtomicUsize = AtomicUsize::new(0);

/// Something is being sent or received as long as this lives.
pub struct Busy(());

pub fn busy() -> Busy {
    BUSY.fetch_add(1, Ordering::SeqCst);
    Busy(())
}

impl Drop for Busy {
    fn drop(&mut self) {
        BUSY.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Nobody would notice the app starting again.
fn at_rest(app: &AppHandle) -> bool {
    static SINCE: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let up = SINCE.get_or_init(Instant::now).elapsed().as_millis() as u64;
    let st = app.state::<AppState>();
    up >= crate::state::away_after() && !st.in_use() && BUSY.load(Ordering::SeqCst) == 0 && state(app).unsent.lock().unwrap().is_empty() && !ui::small_windows(app)
}

// ---------------------------------------------------------------- this copy of the app

/// The file of a release that fits this copy, and whether it can be installed without help.
fn kind() -> Option<(&'static str, bool)> {
    if let Ok(k) = std::env::var("POPUPMESSENGER_UPDATE_KIND") {
        return (k != "none").then(|| (&*Box::leak(k.into_boxed_str()), true)); // tests
    }
    if crate::profile().is_some() {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    #[cfg(windows)]
    {
        // The MSI installs for everyone, which takes an administrator.
        let all = ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"].iter().filter_map(std::env::var_os).any(|p| exe.starts_with(p));
        if all {
            return Some(("windows-x64-msi", false));
        }
        // Where its installer put it; not one that was only built or unpacked.
        exe.with_file_name("uninstall.exe").is_file().then_some(("windows-x64", true))
    }
    #[cfg(target_os = "macos")]
    {
        let app = bundle(&exe)?;
        // Opened from the disk image or a download folder, macOS runs a hidden copy.
        let ours = !app.starts_with("/Volumes") && !app.to_string_lossy().contains("/AppTranslocation/");
        Some(("macos-universal", ours && app.parent().is_some_and(writable)))
    }
    #[cfg(target_os = "linux")]
    {
        let _ = exe;
        let image = PathBuf::from(std::env::var_os("APPIMAGE")?);
        // Built on Ubuntu 24.04, or for systems too old for that.
        let new = glibc() >= (2, 39);
        if image.starts_with("/opt/popup-messenger") {
            return Some((if new { "linux-x64-deb" } else { "linux-x64-deb-ubuntu22.04" }, false));
        }
        Some((if new { "linux-x64" } else { "linux-x64-ubuntu22.04" }, image.parent().is_some_and(writable)))
    }
}

#[cfg(target_os = "macos")]
fn bundle(exe: &Path) -> Option<PathBuf> {
    exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")).map(Path::to_path_buf)
}

#[cfg(unix)]
fn writable(dir: &Path) -> bool {
    let p = dir.join(format!(".pm-{}", crate::state::new_id()));
    let ok = std::fs::write(&p, b"").is_ok();
    let _ = std::fs::remove_file(p);
    ok
}

#[cfg(target_os = "linux")]
fn glibc() -> (u32, u32) {
    extern "C" {
        fn gnu_get_libc_version() -> *const std::ffi::c_char;
    }
    let v = unsafe { std::ffi::CStr::from_ptr(gnu_get_libc_version()) }.to_string_lossy().into_owned();
    let mut n = v.split('.').map(|p| p.parse().unwrap_or(0));
    (n.next().unwrap_or(0), n.next().unwrap_or(0))
}

// ---------------------------------------------------------------- looking for a version

fn version_of(s: &str) -> Option<[u64; 3]> {
    let v: Vec<u64> = s.split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    v.try_into().ok()
}

fn key() -> PublicKey {
    // Test builds have a key of their own.
    PublicKey::decode(option_env!("PM_UPDATE_KEY").unwrap_or(include_str!("../../relay/updates.pub"))).expect("updates.pub")
}

fn read_list(list: &str, sig: &str, key: &PublicKey) -> R<Manifest> {
    if list.len() > LIST_MAX {
        return Err("업데이트 목록이 너무 큽니다".into());
    }
    let sig = Signature::decode(sig).map_err(|_| "업데이트의 서명이 올바르지 않습니다")?;
    key.verify(list.as_bytes(), &sig, false).map_err(|_| "업데이트의 서명이 맞지 않습니다")?;
    let m: Manifest = serde_json::from_str(list).map_err(|e| e.to_string())?;
    let name = |n: &str| !n.is_empty() && !n.starts_with('.') && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    if version_of(&m.version).is_none() || !m.files.values().all(|f| name(&f.name)) {
        return Err("업데이트 목록이 올바르지 않습니다".into());
    }
    Ok(m)
}

/// The highest version above `current`, and every server that has it, in order.
fn best<T>(current: &str, offers: Vec<(T, Manifest)>) -> Option<(Manifest, Vec<T>)> {
    let now = version_of(current)?;
    let top = offers.iter().filter_map(|o| version_of(&o.1.version)).filter(|v| *v > now).max()?;
    let mut list = None;
    let mut from = Vec::new();
    for (t, m) in offers {
        if version_of(&m.version) == Some(top) {
            list.get_or_insert(m);
            from.push(t);
        }
    }
    Some((list?, from))
}

/// Servers (name, protocol) that the version could not talk to.
fn lost(m: &Manifest, servers: &[(String, u64)]) -> Vec<String> {
    servers.iter().filter(|s| !m.protocols.contains(&s.1)).map(|s| s.0.clone()).collect()
}

/// Which servers the user takes updates from.
fn sources(app: &AppHandle) -> Vec<Arc<Link>> {
    let st = app.state::<AppState>();
    let want = st.settings.lock().unwrap().update_from.clone();
    let links = st.relay.links();
    if want == "off" {
        return vec![];
    }
    // One that is gone does not stop updates for good.
    match links.iter().find(|l| l.id() == want) {
        Some(l) => vec![l.clone()],
        None => links,
    }
}

fn dir(app: &AppHandle) -> PathBuf {
    app.state::<AppState>().dir.join("updates")
}

async fn check(app: &AppHandle) -> R<()> {
    let u = state(app);
    let _one = u.one.lock().await;
    let Some((kind, by_itself)) = kind() else {
        show(app, |s| s.fixed = true);
        return Ok(());
    };
    let was = u.status.lock().unwrap().phase;
    if was != "ready" {
        show(app, |s| (s.phase, s.error) = ("checking", String::new()));
    }
    let r = look(app, kind, by_itself).await;
    show(app, |s| {
        s.checked = now_ms();
        s.error = r.as_ref().err().cloned().unwrap_or_default();
        if ["checking", "loading"].contains(&s.phase) {
            s.phase = "";
        }
    });
    r
}

async fn look(app: &AppHandle, kind: &'static str, by_itself: bool) -> R<()> {
    let u = state(app);
    let current = app.package_info().version.to_string();
    let mut offers = Vec::new();
    let mut trouble = String::new();
    for l in sources(app).into_iter().filter(|l| l.online() && l.config().has("updates")) {
        match relay::request_raw(&l, json!({ "t": "update" })).await {
            Ok(r) if r["manifest"].is_string() => match read_list(r["manifest"].as_str().unwrap_or(""), r["sig"].as_str().unwrap_or(""), &key()) {
                Ok(m) => offers.push((l, m)),
                Err(e) => trouble = format!("{}: {e}", l.config().label()),
            },
            Ok(_) => {}
            Err(e) => trouble = e,
        }
    }
    let Some((m, from)) = best(&current, offers) else {
        *u.ready.lock().unwrap() = None;
        show(app, |s| (s.phase, s.version) = ("", String::new()));
        tidy(app, "");
        return if trouble.is_empty() { Ok(()) } else { Err(trouble) };
    };
    let Some(file) = m.files.get(kind).cloned() else {
        return Err(format!("{} 버전에는 이 컴퓨터용 파일이 없습니다", m.version));
    };
    let servers: Vec<(String, u64)> = app.state::<AppState>().relay.links().iter().map(|l| l.config()).map(|c| (c.label(), c.proto)).collect();
    let blocked = lost(&m, &servers);
    let tried = attempts(app);
    show(app, |s| {
        s.version = m.version.clone();
        s.notes = m.notes.clone();
        s.from = from[0].config().label();
        s.manual = !by_itself;
        s.blocked = blocked.clone();
        s.failed = tried.version == m.version && tried.count >= TRIES;
    });
    if !blocked.is_empty() && *u.anyway.lock().unwrap() != m.version {
        *u.ready.lock().unwrap() = None;
        show(app, |s| s.phase = "blocked");
        return Ok(());
    }
    tidy(app, &m.version);
    let to = dir(app).join(&m.version).join(&file.name);
    let mut last = String::new();
    for l in &from {
        match fetch(app, l, &m.version, kind, &file, &to).await {
            Ok(()) => {
                *u.ready.lock().unwrap() = Some((to, kind));
                show(app, |s| s.phase = "ready");
                return Ok(());
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Removes downloads of other versions.
fn tidy(app: &AppHandle, keep: &str) {
    for e in std::fs::read_dir(dir(app)).into_iter().flatten().flatten() {
        if e.path().is_dir() && e.file_name().to_string_lossy() != keep {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

fn hash(p: &Path) -> Option<(u64, String)> {
    let mut f = std::fs::File::open(p).ok()?;
    let mut h = Sha256::new();
    let n = std::io::copy(&mut f, &mut h).ok()?;
    Some((n, hex(&h.finalize())))
}

async fn fits(p: &Path, file: &File) -> bool {
    let (p, want) = (p.to_path_buf(), (file.size, file.sha256.clone()));
    tauri::async_runtime::spawn_blocking(move || hash(&p) == Some(want)).await.unwrap_or(false)
}

/// Downloads a file, going on where an earlier attempt stopped.
async fn fetch(app: &AppHandle, link: &Arc<Link>, version: &str, kind: &str, file: &File, to: &Path) -> R<()> {
    if fits(to, file).await {
        return Ok(());
    }
    let es = |e: std::io::Error| e.to_string();
    tokio::fs::create_dir_all(to.parent().ok_or("")?).await.map_err(es)?;
    let part = to.with_extension("part");
    let mut done = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    if done >= file.size {
        let _ = std::fs::remove_file(&part);
        done = 0;
    }
    let mut io = relay::transfer_conn(link).await?;
    write_frame(&mut io, &json!({ "t": "update_fetch", "rid": "u", "version": version, "file": kind, "from": done })).await?;
    let h = read_frame(&mut io, IO_TIMEOUT).await?;
    if h["t"] != "update_file" {
        return Err(err_text(&h));
    }
    let mut left = h["size"].as_u64().unwrap_or(0);
    if done + left != file.size {
        return Err("업데이트 파일의 크기가 다릅니다".into());
    }
    let mut f = tokio::fs::OpenOptions::new().create(true).append(true).open(&part).await.map_err(es)?;
    let mut b = vec![0u8; 256 << 10];
    let mut told = Instant::now();
    show(app, |s| (s.phase, s.done, s.total) = ("loading", done, file.size));
    while left > 0 {
        let want = left.min(b.len() as u64) as usize;
        let n = timeout(IO_TIMEOUT, io.read(&mut b[..want])).await.map_err(|_| "시간 초과".to_string())?.map_err(es)?;
        if n == 0 {
            return Err("연결이 끊어졌습니다".into());
        }
        f.write_all(&b[..n]).await.map_err(es)?;
        left -= n as u64;
        if told.elapsed() > Duration::from_millis(300) {
            told = Instant::now();
            show(app, |s| s.done = file.size - left);
        }
    }
    f.flush().await.map_err(es)?;
    drop(f);
    if !fits(&part, file).await {
        let _ = std::fs::remove_file(&part);
        return Err("받은 업데이트 파일이 목록과 다릅니다".into());
    }
    std::fs::rename(&part, to).map_err(es)
}

// ---------------------------------------------------------------- installing

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Tried {
    version: String,
    count: u32,
}

fn attempts(app: &AppHandle) -> Tried {
    std::fs::read(dir(app).join("tried.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Puts the new version in place of this one. With `again` it is started afterwards, as
/// this one is now: with its window, or waiting in the tray. Ends the app.
fn install(app: &AppHandle, again: bool) -> R<()> {
    static ONCE: AtomicBool = AtomicBool::new(false);
    let (path, kind) = state(app).ready.lock().unwrap().clone().ok_or("설치할 업데이트가 없습니다")?;
    if ONCE.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let version = state(app).status.lock().unwrap().version.clone();
    let mut t = attempts(app);
    t.count = if t.version == version { t.count + 1 } else { 1 };
    t.version = version;
    let _ = std::fs::write(dir(app).join("tried.json"), serde_json::to_vec(&t).unwrap_or_default());
    let hidden = ui::find(app, "main").is_none();
    match replace(&path, kind, again, hidden) {
        Ok(()) => {
            app.exit(0);
            Ok(())
        }
        Err(e) => {
            ONCE.store(false, Ordering::SeqCst);
            show(app, |s| s.error = format!("설치하지 못했습니다: {e}"));
            Err(e)
        }
    }
}

#[cfg(windows)]
fn replace(path: &Path, _kind: &str, again: bool, hidden: bool) -> R<()> {
    use std::os::windows::process::CommandExt;
    // The installer waits for nothing: it ends what still runs, and starts the new one.
    let mut c = std::process::Command::new(path);
    c.args(["/S", "/UPDATE"]);
    if again {
        c.arg("/R");
        if hidden {
            c.raw_arg("/ARGS --autostart");
        }
    }
    c.spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Starts `cmd` once this process is gone.
#[cfg(unix)]
fn after_us(cmd: &str, args: &[&std::ffi::OsStr]) -> R<()> {
    let pid = std::process::id().to_string();
    std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("i=0; while kill -0 \"$0\" 2>/dev/null && [ $i -lt 150 ]; do sleep 0.2; i=$((i+1)); done; exec {cmd}"))
        .arg(pid)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(target_os = "macos")]
fn replace(path: &Path, _kind: &str, again: bool, hidden: bool) -> R<()> {
    let es = |e: std::io::Error| e.to_string();
    let app = std::env::current_exe().ok().and_then(|e| bundle(&e)).ok_or("앱의 위치를 알 수 없습니다")?;
    let run = |c: &str, a: &[&std::ffi::OsStr]| -> R<()> {
        let o = std::process::Command::new(c).args(a).output().map_err(es)?;
        if o.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&o.stderr).trim().to_string()) }
    };
    let out = path.with_file_name("new");
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).map_err(es)?;
    run("/usr/bin/ditto", &["-x".as_ref(), "-k".as_ref(), path.as_os_str(), out.as_os_str()])?;
    let new = std::fs::read_dir(&out).map_err(es)?.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == "app")).ok_or("압축 파일에 앱이 없습니다")?;
    run("/usr/bin/codesign", &["--verify".as_ref(), "--deep".as_ref(), "--strict".as_ref(), new.as_os_str()])?;
    // Next to the old one first: then only names change.
    let at = app.parent().ok_or("")?;
    let id = crate::state::new_id();
    let (fresh, old) = (at.join(format!(".PopupMessenger-{id}.app")), at.join(format!(".PopupMessenger-old-{id}.app")));
    if let Err(e) = run("/usr/bin/ditto", &[new.as_os_str(), fresh.as_os_str()]) {
        let _ = std::fs::remove_dir_all(&fresh);
        return Err(e);
    }
    std::fs::rename(&app, &old).map_err(es)?;
    if let Err(e) = std::fs::rename(&fresh, &app) {
        let _ = std::fs::rename(&old, &app);
        let _ = std::fs::remove_dir_all(&fresh);
        return Err(es(e));
    }
    let _ = std::fs::remove_dir_all(&out);
    let flag = if hidden { "--autostart" } else { "--updated" };
    // `rm`: this process still runs from the old one.
    let go = if again { "/bin/sh -c 'rm -rf \"$1\"; exec /usr/bin/open \"$0\" --args \"$2\"' \"$1\" \"$2\" \"$3\"" } else { "/bin/rm -rf \"$2\"" };
    after_us(go, &[app.as_os_str(), old.as_os_str(), flag.as_ref()])
}

#[cfg(target_os = "linux")]
fn replace(path: &Path, _kind: &str, again: bool, hidden: bool) -> R<()> {
    use std::os::unix::fs::PermissionsExt;
    let es = |e: std::io::Error| e.to_string();
    let image = PathBuf::from(std::env::var_os("APPIMAGE").ok_or("앱의 위치를 알 수 없습니다")?);
    let fresh = image.with_file_name(format!(".PopupMessenger-{}", crate::state::new_id()));
    let put = || {
        std::fs::copy(path, &fresh)?;
        std::fs::set_permissions(&fresh, std::fs::Permissions::from_mode(0o755))?;
        std::fs::rename(&fresh, &image)
    };
    if let Err(e) = put() {
        let _ = std::fs::remove_file(&fresh);
        return Err(es(e));
    }
    if again {
        let flag = if hidden { "--autostart" } else { "--updated" };
        after_us("\"$1\" \"$2\"", &[image.as_os_str(), flag.as_ref()])?;
    }
    Ok(())
}

// ---------------------------------------------------------------- running

pub fn start(app: &AppHandle) {
    at_rest(app); // from now on counts
    let current = app.package_info().version.to_string();
    let t = attempts(app);
    let came = version_of(&t.version).is_some() && version_of(&current) >= version_of(&t.version);
    if came {
        // It worked; nothing of it is needed any more.
        let _ = std::fs::remove_dir_all(dir(app));
    }
    show(app, |s| {
        s.current = current;
        s.fixed = kind().is_none();
    });
    let a = app.clone();
    tauri::async_runtime::spawn(async move {
        // After the servers are connected, and not everyone at once.
        let first = if std::env::var_os("POPUPMESSENGER_AWAY_SECS").is_some() { 5 } else { 60 + rand::random::<u64>() % 120 };
        tokio::time::sleep(Duration::from_secs(first)).await;
        loop {
            let _ = check(&a).await;
            let u = state(&a);
            tokio::select! {
                _ = tokio::time::sleep(EVERY) => {}
                _ = u.wake.notified() => {
                    let wait = if std::env::var_os("POPUPMESSENGER_AWAY_SECS").is_some() { 1 } else { rand::random::<u64>() % 180 };
                    tokio::time::sleep(Duration::from_secs(wait)).await;
                }
            }
        }
    });
    let a = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(if std::env::var_os("POPUPMESSENGER_AWAY_SECS").is_some() { 1 } else { 15 })).await;
            if alone(&a) && at_rest(&a) {
                let b = a.clone();
                let _ = a.run_on_main_thread(move || {
                    let _ = install(&b, true);
                });
            }
        }
    });
}

/// It may be installed without asking.
fn alone(app: &AppHandle) -> bool {
    let s = state(app).status.lock().unwrap().clone();
    s.phase == "ready" && !s.manual && !s.failed && app.state::<AppState>().settings.lock().unwrap().update_from != "off"
}

/// A server has something new, or one was connected.
pub fn news(app: &AppHandle) {
    state(app).wake.notify_one();
}

/// The user quits: a good moment. Returns whether the app ends by this.
pub fn on_quit(app: &AppHandle) -> bool {
    alone(app) && install(app, false).is_ok()
}

// ---------------------------------------------------------------- commands

#[tauri::command]
pub fn update_status(app: AppHandle) -> Value {
    let st = app.state::<AppState>();
    let sources: Vec<Value> = st.relay.links().iter().map(|l| l.config()).map(|c| json!({ "id": c.id, "label": c.label(), "has": c.has("updates") })).collect();
    let mut v = json!(*state(&app).status.lock().unwrap());
    v["sources"] = json!(sources);
    v
}

#[tauri::command]
pub async fn update_check(app: AppHandle) -> R<()> {
    check(&app).await
}

/// `anyway`: although a server would be lost.
#[tauri::command]
pub async fn update_install(app: AppHandle, anyway: bool) -> R<()> {
    if anyway {
        let v = state(&app).status.lock().unwrap().version.clone();
        *state(&app).anyway.lock().unwrap() = v;
        check(&app).await?;
    }
    let (path, manual) = {
        let u = state(&app);
        let r = u.ready.lock().unwrap().clone().ok_or("아직 내려받지 못했습니다")?;
        let manual = u.status.lock().unwrap().manual;
        (r.0, manual)
    };
    if manual {
        // The system's own installer, which asks for the administrator.
        use tauri_plugin_opener::OpenerExt;
        return app.opener().open_path(path.to_string_lossy(), None::<&str>).map_err(|e| e.to_string());
    }
    let a = app.clone();
    app.run_on_main_thread(move || {
        let _ = install(&a, true);
    })
    .map_err(|e| e.to_string())
}

/// This window has something written that was not sent (or no longer has).
#[tauri::command]
pub fn unsent(app: AppHandle, window: tauri::WebviewWindow, on: bool) {
    let u = state(&app);
    let mut s = u.unsent.lock().unwrap();
    if on {
        s.insert(window.label().into());
    } else {
        s.remove(window.label());
    }
}

/// A window was closed.
pub fn forget(app: &AppHandle, label: &str) {
    if let Some(u) = app.try_state::<Updater>() {
        u.unsent.lock().unwrap().remove(label);
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn m(v: &str, protocols: &[u64]) -> Manifest {
        Manifest { version: v.into(), notes: String::new(), protocols: protocols.to_vec(), files: BTreeMap::new() }
    }

    #[test]
    fn the_highest_version_wins() {
        let got = best("0.5.0", vec![("a", m("0.5.1", &[1])), ("b", m("0.10.0", &[1])), ("c", m("0.10.0", &[1])), ("d", m("0.4.0", &[1]))]).unwrap();
        assert_eq!((got.0.version.as_str(), got.1), ("0.10.0", vec!["b", "c"]));
        assert!(best("0.5.0", vec![("a", m("0.5.0", &[1])), ("b", m("0.4.9", &[1]))]).is_none(), "never back");
    }

    #[test]
    fn no_server_is_lost() {
        let servers = [("A".to_string(), 1), ("B".to_string(), 2)];
        assert!(lost(&m("1.0.0", &[1, 2]), &servers).is_empty());
        assert_eq!(lost(&m("1.0.0", &[2, 3]), &servers), ["A"]);
    }

    #[test]
    fn only_signed_lists() {
        let k = PublicKey::decode(include_str!("../../relay/tests/updates/key.pub")).unwrap();
        let (list, sig) = (include_str!("../../relay/tests/updates/updates.json"), include_str!("../../relay/tests/updates/updates.json.minisig"));
        assert_eq!(read_list(list, sig, &k).unwrap().version, "9.9.9");
        assert!(read_list(&list.replace("9.9.9", "9.9.8"), sig, &k).is_err());
        assert!(read_list(list, sig, &PublicKey::decode(include_str!("../../relay/updates.pub")).unwrap()).is_err(), "someone else's");
    }
}
