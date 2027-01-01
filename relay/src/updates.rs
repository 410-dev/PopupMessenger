//! New versions of the desktop apps, handed out to the apps that are connected (protocol 14).
//!
//! Releases are signed by whoever publishes the app, and the apps check that themselves: this
//! server only keeps the files and passes them on. It takes them from the project's releases
//! on GitHub (`UPDATES_URL` for another place), or from an administrator where there is no
//! internet. `ServerSettings::updates` says whether new ones are offered at once ("auto"),
//! after an administrator agreed ("approve") or not at all ("off").

use crate::{frame, relay, store, Server};
use minisign_verify::{PublicKey, Signature};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

pub const MANIFEST: &str = "updates.json";
pub const SIGNATURE: &str = "updates.json.minisig";
const EVERY: Duration = Duration::from_secs(3600);
const FROM: &str = "https://github.com/410-dev/PopupMessenger/releases/latest/download";
/// Of one file, and of the list.
pub const FILE_MAX: u64 = 1 << 30;
const LIST_MAX: u64 = 256 << 10;

type R<T> = Result<T, String>;

/// What a release consists of. Signed as a whole: with the hashes in it the files are too.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub version: String,
    #[serde(default)]
    pub notes: String,
    /// Relay protocols this version of the app speaks.
    #[serde(default)]
    pub protocols: Vec<u64>,
    /// "windows-x64", "macos-universal", … -> file.
    pub files: BTreeMap<String, File>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct File {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// Offered to the apps.
    pub live: Option<String>,
    /// Here, for an administrator to approve.
    pub waiting: Option<String>,
    /// Taken back by an administrator: not offered again by itself.
    pub held: Option<String>,
    pub checked: i64,
    pub error: String,
}

pub struct Updates {
    dir: PathBuf,
    state: Mutex<State>,
    /// One fetch or import at a time.
    busy: tokio::sync::Mutex<()>,
}

fn key() -> &'static PublicKey {
    static KEY: OnceLock<PublicKey> = OnceLock::new();
    KEY.get_or_init(|| {
        // Test builds have a key of their own.
        let test = option_env!("PM_UPDATE_KEY").map(str::to_string).or_else(|| std::env::var("PM_UPDATE_KEY").ok().filter(|_| cfg!(debug_assertions)));
        PublicKey::decode(&test.unwrap_or(include_str!("../updates.pub").into())).expect("updates.pub")
    })
}

/// "1.2.3" as numbers; anything else is no version.
pub fn version_of(s: &str) -> Option<[u64; 3]> {
    let v: Vec<u64> = s.split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    v.try_into().ok()
}

/// The list of a release, if it is signed and makes sense.
pub fn check(list: &[u8], sig: &str, key: &PublicKey) -> R<Manifest> {
    let sig = Signature::decode(sig).map_err(|_| "서명 파일이 올바르지 않습니다")?;
    key.verify(list, &sig, false).map_err(|_| "서명이 맞지 않습니다")?;
    let m: Manifest = serde_json::from_slice(list).map_err(|e| e.to_string())?;
    if version_of(&m.version).is_none() || m.files.is_empty() {
        return Err("업데이트 목록이 올바르지 않습니다".into());
    }
    for f in m.files.values() {
        if !plain_name(&f.name) || f.size == 0 || f.size > FILE_MAX {
            return Err(format!("파일 정보가 올바르지 않습니다: {}", f.name));
        }
    }
    Ok(m)
}

/// Only a name, never a path.
pub fn plain_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 200 && !n.starts_with('.') && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn http() -> R<reqwest::Client> {
    use tokio_rustls::rustls;
    let mut roots = rustls::RootCertStore::empty();
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    // GitHub keeps the files elsewhere and redirects; what comes is checked anyway.
    reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .user_agent("popup-relay")
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())
}

/// Downloads to `to`; returns the SHA-256.
async fn download(c: &reqwest::Client, url: &str, to: &Path, max: u64) -> R<String> {
    let mut r = c.get(url).send().await.map_err(|e| e.without_url().to_string())?;
    if !r.status().is_success() {
        return Err(format!("{}: {}", url.rsplit('/').next().unwrap_or(""), r.status()));
    }
    let mut f = tokio::fs::File::create(to).await.map_err(|e| e.to_string())?;
    let (mut h, mut n) = (Sha256::new(), 0u64);
    while let Some(b) = r.chunk().await.map_err(|e| e.without_url().to_string())? {
        n += b.len() as u64;
        if n > max {
            return Err("파일이 예상보다 큽니다".into());
        }
        h.update(&b);
        f.write_all(&b).await.map_err(|e| e.to_string())?;
    }
    f.flush().await.map_err(|e| e.to_string())?;
    Ok(hex(&h.finalize()))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

async fn hash(p: &Path) -> R<(u64, String)> {
    let mut f = tokio::fs::File::open(p).await.map_err(|e| e.to_string())?;
    let (mut h, mut n, mut b) = (Sha256::new(), 0u64, vec![0u8; 256 << 10]);
    loop {
        let k = f.read(&mut b).await.map_err(|e| e.to_string())?;
        if k == 0 {
            return Ok((n, hex(&h.finalize())));
        }
        n += k as u64;
        h.update(&b[..k]);
    }
}

impl Updates {
    pub fn open(data: &Path) -> Self {
        let dir = data.join("updates");
        let mut s: State = std::fs::read(dir.join("state.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let here = |v: &Option<String>| v.as_ref().is_some_and(|v| dir.join(v).join(MANIFEST).is_file());
        if !here(&s.live) {
            s.live = None;
        }
        if !here(&s.waiting) {
            s.waiting = None;
        }
        Self { dir, state: Mutex::new(s), busy: tokio::sync::Mutex::new(()) }
    }

    pub fn state(&self) -> State {
        self.state.lock().unwrap().clone()
    }

    fn change(&self, f: impl FnOnce(&mut State)) {
        let mut s = self.state.lock().unwrap();
        f(&mut s);
        let _ = std::fs::create_dir_all(&self.dir);
        let tmp = self.dir.join("state.tmp");
        if std::fs::write(&tmp, serde_json::to_vec(&*s).unwrap_or_default()).is_ok() {
            let _ = std::fs::rename(tmp, self.dir.join("state.json"));
        }
    }

    /// The list of a version that is here, with its signature, as they were published.
    fn list(&self, version: &str) -> Option<(String, String, Manifest)> {
        let d = self.dir.join(version);
        let list = std::fs::read_to_string(d.join(MANIFEST)).ok()?;
        let sig = std::fs::read_to_string(d.join(SIGNATURE)).ok()?;
        let m = serde_json::from_str(&list).ok()?;
        Some((list, sig, m))
    }

    /// Where an administrator's files go until `import`.
    pub fn incoming(&self) -> PathBuf {
        self.dir.join("incoming")
    }

    /// A complete, checked folder becomes a version.
    fn admit(&self, from: &Path, version: &str, auto: bool) -> R<()> {
        let to = self.dir.join(version);
        let _ = std::fs::remove_dir_all(&to);
        std::fs::rename(from, &to).map_err(|e| e.to_string())?;
        self.change(|s| {
            if auto && s.held.as_deref() != Some(version) {
                s.live = Some(version.into());
                s.waiting = None;
            } else {
                s.waiting = Some(version.into());
            }
        });
        self.tidy();
        Ok(())
    }

    fn tidy(&self) {
        let s = self.state();
        for e in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if version_of(&n).is_some() && Some(&n) != s.live.as_ref() && Some(&n) != s.waiting.as_ref() {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
}

pub fn mode(server: &Server) -> String {
    server.server_settings().updates
}

/// Tells the apps that there is something new.
fn tell(server: &Server) {
    for t in server.tenants() {
        t.hub.broadcast(&json!({ "t": "event", "e": "update" }));
    }
}

/// Looks for a newer release. Returns whether one was found.
pub async fn fetch(server: &Server) -> R<bool> {
    let u = &server.updates;
    let _one = u.busy.lock().await;
    let r = fetch_in(server).await;
    u.change(|s| {
        s.checked = store::now_ms();
        s.error = r.as_ref().err().cloned().unwrap_or_default();
    });
    if r == Ok(true) {
        tell(server);
    }
    r
}

async fn fetch_in(server: &Server) -> R<bool> {
    let u = &server.updates;
    let base = std::env::var("UPDATES_URL").ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| FROM.into());
    let base = base.trim_end_matches('/');
    let c = http()?;
    let tmp = u.dir.join("fetching");
    let _ = tokio::fs::remove_dir_all(&tmp).await;
    tokio::fs::create_dir_all(&tmp).await.map_err(|e| e.to_string())?;
    for n in [MANIFEST, SIGNATURE] {
        download(&c, &format!("{base}/{n}"), &tmp.join(n), LIST_MAX).await?;
    }
    let read = |n: &str| std::fs::read(tmp.join(n)).map_err(|e| e.to_string());
    let m = check(&read(MANIFEST)?, &String::from_utf8_lossy(&read(SIGNATURE)?), key())?;
    let s = u.state();
    let have = [&s.live, &s.waiting].into_iter().flatten().filter_map(|v| version_of(v)).max();
    if version_of(&m.version) <= have {
        let _ = tokio::fs::remove_dir_all(&tmp).await;
        return Ok(false);
    }
    for f in m.files.values() {
        let got = download(&c, &format!("{base}/{}", f.name), &tmp.join(&f.name), f.size).await?;
        if got != f.sha256 {
            return Err(format!("{}: 받은 파일이 목록과 다릅니다", f.name));
        }
    }
    u.admit(&tmp, &m.version, mode(server) == "auto")?;
    Ok(true)
}

/// Takes what an administrator uploaded.
pub async fn import(server: &Server) -> R<String> {
    let u = &server.updates;
    let _one = u.busy.lock().await;
    let d = u.incoming();
    let read = |n: &str| std::fs::read(d.join(n)).map_err(|_| format!("{n} 파일이 필요합니다"));
    let m = check(&read(MANIFEST)?, &String::from_utf8_lossy(&read(SIGNATURE)?), key())?;
    for f in m.files.values() {
        let (n, h) = hash(&d.join(&f.name)).await.map_err(|_| format!("{} 파일이 필요합니다", f.name))?;
        if n != f.size || h != f.sha256 {
            return Err(format!("{}: 파일이 목록과 다릅니다", f.name));
        }
    }
    for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if ![MANIFEST, SIGNATURE].contains(&n.as_str()) && !m.files.values().any(|f| f.name == n) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    // Put there by hand: meant to be offered.
    u.change(|s| s.held = None);
    u.admit(&d, &m.version, true)?;
    tell(server);
    Ok(m.version)
}

/// Offers what waits.
pub fn approve(server: &Server) -> R<String> {
    let v = server.updates.state().waiting.ok_or("승인할 버전이 없습니다")?;
    server.updates.change(|s| {
        s.live = s.waiting.take();
        s.held = None;
    });
    server.updates.tidy();
    tell(server);
    Ok(v)
}

/// Stops offering the current version. Apps that have it keep it.
pub fn withdraw(server: &Server) -> R<String> {
    let v = server.updates.state().live.ok_or("배포 중인 버전이 없습니다")?;
    server.updates.change(|s| {
        s.held = s.live.clone();
        if s.waiting.is_none() {
            s.waiting = s.live.take();
        }
        s.live = None;
    });
    server.updates.tidy();
    Ok(v)
}

/// For the admin page.
pub fn info(server: &Server) -> Value {
    let s = server.updates.state();
    let about = |v: &Option<String>| {
        v.as_ref().and_then(|v| server.updates.list(v)).map(|(_, _, m)| {
            json!({ "version": m.version, "notes": m.notes, "files": m.files.values().map(|f| json!({ "name": f.name, "size": f.size })).collect::<Vec<_>>() })
        })
    };
    json!({ "mode": mode(server), "live": about(&s.live), "waiting": about(&s.waiting), "checked": s.checked, "error": s.error })
}

/// `update`: the signed list of the version offered, or nothing.
pub fn offer(server: &Server) -> Value {
    let live = server.updates.state().live.filter(|_| mode(server) != "off").and_then(|v| server.updates.list(&v));
    match live {
        Some((list, sig, _)) => json!({ "t": "update", "manifest": list, "sig": sig }),
        None => json!({ "t": "update", "manifest": null }),
    }
}

/// `update_fetch` {version, file, from}: a file of the version offered, from a byte on.
pub async fn send(server: &Server, io: &mut Box<dyn relay::Io>, req: &Value) -> Result<(), String> {
    let rid = &req["rid"];
    let u = &server.updates;
    let live = u.state().live.filter(|v| mode(server) != "off" && req["version"] == v.as_str());
    let found = live.and_then(|v| Some((u.dir.join(&v), u.list(&v)?.2.files.get(req["file"].as_str()?)?.clone())));
    let open = match &found {
        Some((d, f)) => tokio::fs::File::open(d.join(&f.name)).await.ok(),
        None => None,
    };
    let (Some((_, info)), Some(mut f)) = (found, open) else {
        return frame::write(io, &relay::err_frame(rid, &relay::perr("not_found", "이 서버에 없는 업데이트입니다"))).await;
    };
    let from = req["from"].as_u64().unwrap_or(0).min(info.size);
    f.seek(std::io::SeekFrom::Start(from)).await.map_err(|e| e.to_string())?;
    let mut left = info.size - from;
    frame::write(io, &json!({ "t": "update_file", "rid": rid, "size": left })).await?;
    let mut b = vec![0u8; 256 << 10];
    while left > 0 {
        let want = left.min(b.len() as u64) as usize;
        let n = f.read(&mut b[..want]).await.map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("update file is truncated".into());
        }
        tokio::time::timeout(Duration::from_secs(60), io.write_all(&b[..n])).await.map_err(|_| "timeout".to_string())?.map_err(|e| e.to_string())?;
        left -= n as u64;
    }
    io.flush().await.map_err(|e| e.to_string())
}

pub async fn run(server: Arc<Server>) {
    tokio::time::sleep(Duration::from_secs(20)).await;
    loop {
        if mode(&server) != "off" {
            // Also shown on the admin page.
            if let Err(e) = fetch(&server).await {
                eprintln!("updates: {e}");
            }
        }
        tokio::time::sleep(EVERY).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(version_of("0.10.0") > version_of("0.9.9"));
        for bad in ["", "1.2", "1.2.3.4", "1.2.x", "../a", "1.2.3-beta"] {
            assert!(version_of(bad).is_none(), "{bad}");
        }
        assert!(plain_name("PopupMessenger_0.6.0_x64-setup.exe"));
        for bad in ["", "..", ".x", "a/b", "a\\b", "가.exe"] {
            assert!(!plain_name(bad), "{bad}");
        }
    }

    /// Made with `minisign` for this test.
    #[test]
    fn only_signed_lists() {
        let k = PublicKey::decode(include_str!("../tests/updates/key.pub")).unwrap();
        let (list, sig) = (include_bytes!("../tests/updates/updates.json"), include_str!("../tests/updates/updates.json.minisig"));
        assert_eq!(check(list, sig, &k).unwrap().version, "9.9.9");
        let mut other = list.to_vec();
        other[20] ^= 1;
        assert!(check(&other, sig, &k).is_err());
        assert!(check(list, sig, key()).is_err() || option_env!("PM_UPDATE_KEY").is_some(), "another's key");
        assert!(check(list, "", &k).is_err());
    }
}
