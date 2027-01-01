//! Chat rooms (docs/relay-protocol.md 11), shared by the desktop and mobile clients.
//! `crate::chat_host` adapts each app: its connections, files and notifications.
//!
//! The server keeps the messages. This side keeps the room list and the end of each
//! opened room (`chat.json`), already decrypted, and follows changes by the room's `rev`.
//! For searching and looking back all of it is also kept in history.rs, filled in the
//! background (`index`).

use crate::chat_host as host;
use crate::e2ee;
use crate::history::{self, Extent, History};
use crate::preview;
use crate::relay_io::*;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::timeout;

const ALG: &str = "room-xchacha20poly1305-v1";
const PAGE: i64 = 50;
/// Between two pages of old messages fetched for history.rs: no hurry, no load.
const INDEX_PAUSE: Duration = Duration::from_millis(400);
/// A still of a video, as sent with it.
const POSTER_MAX: usize = 48 * 1024;
/// Messages of a room kept on disk.
const KEEP: usize = 60;
/// Larger pictures are shown as files.
const PICTURE_MAX: u64 = 30 * 1024 * 1024;
const CACHE_DAYS: u64 = 30;

type R<T> = Result<T, String>;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Room {
    conn: String,
    /// As the server shows it to us (protocol 11.1).
    view: Value,
    /// Decrypted name.
    title: String,
    /// What was read of it, oldest first; empty until first opened.
    msgs: Vec<Msg>,
    /// It was opened once; changes up to `synced` are in `msgs`.
    loaded: bool,
    synced: i64,
    /// There are older messages on the server.
    more: bool,
    /// What only this user calls it, decrypted.
    alias: String,
    /// Deleted on this device up to here (`view.cleared`: on all of the user's devices).
    cleared: i64,
}

impl Room {
    /// Messages up to this seq were deleted by the user.
    fn gone(&self) -> i64 {
        self.cleared.max(self.view["cleared"].as_i64().unwrap_or(0))
    }

    fn forget_cleared(&mut self) {
        let upto = self.gone();
        self.msgs.retain(|m| m.seq > upto);
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Msg {
    pub id: String,
    pub seq: i64,
    pub rev: i64,
    /// "msg" or "sys".
    pub kind: String,
    pub from: String,
    pub from_name: String,
    pub ts: i64,
    pub text: String,
    /// {name, size, poster?}
    pub files: Vec<Value>,
    pub files_expired: bool,
    /// The message answered: {id, name, text}.
    pub reply: Value,
    pub deleted: bool,
    /// "create", "invite", "leave" or "rename", with the people it is about.
    pub sys: String,
    pub names: Vec<String>,
    /// Of the first link in it (preview.rs); comes after the message.
    #[serde(skip_serializing_if = "Value::is_null")]
    pub preview: Value,
    /// Waiting for the room key; `raw` is opened when it comes.
    pub locked: bool,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub(crate) raw: Value,
    /// Key of the attachments.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) fk: String,
}

#[derive(Default)]
pub struct Chat {
    rooms: Mutex<Vec<Room>>,
    /// (connection, room, epoch) -> key.
    keys: Mutex<HashMap<(String, String, i64), e2ee::Key>>,
    saving: AtomicBool,
    /// One key exchange at a time.
    sharing: tokio::sync::Mutex<()>,
    /// One sync at a time, so changes are applied in order.
    syncing: tokio::sync::Mutex<()>,
    /// Connections whose history is being fetched; true: and something changed since.
    indexing: Mutex<HashMap<String, bool>>,
}

impl Chat {
    pub fn load(dir: &Path) -> Self {
        let rooms = std::fs::read(dir.join("chat.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        // Attachments looked at long ago; the server still has them if anyone does.
        for e in std::fs::read_dir(dir.join("chat-files")).into_iter().flatten().flatten() {
            let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
            if old.is_some_and(|d| d > Duration::from_secs(CACHE_DAYS * 86400)) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
        Self { rooms: Mutex::new(rooms), ..Default::default() }
    }

    fn room<T>(&self, conn: &str, room: &str, f: impl FnOnce(&mut Room) -> T) -> Option<T> {
        self.rooms.lock().unwrap().iter_mut().find(|r| r.conn == conn && r.view["id"] == room).map(f)
    }

    fn key(&self, conn: &str, room: &str, epoch: i64) -> Option<e2ee::Key> {
        self.keys.lock().unwrap().get(&(conn.into(), room.into(), epoch)).copied()
    }
}

fn state(app: &AppHandle) -> tauri::State<'_, Chat> {
    app.state::<Chat>()
}

fn past(app: &AppHandle) -> tauri::State<'_, History> {
    app.state::<History>()
}

/// Writes `chat.json` a moment later, once for many changes.
fn save(app: &AppHandle) {
    if state(app).saving.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let st = state(&app);
        st.saving.store(false, Ordering::SeqCst);
        let mut rooms = st.rooms.lock().unwrap().clone();
        for r in &mut rooms {
            if r.msgs.len() > KEEP {
                r.msgs.drain(..r.msgs.len() - KEEP);
                r.more = true;
            }
        }
        let p = host::dir(&app).join("chat.json");
        let tmp = p.with_extension("tmp");
        if std::fs::write(&tmp, serde_json::to_vec(&rooms).unwrap_or_default()).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    });
}

/// Tells the windows that a room (or with an empty id the list) changed.
fn changed(app: &AppHandle, conn: &str, room: &str) {
    save(app);
    let _ = app.emit("chat", json!({ "conn": conn, "room": room }));
    host::unread_changed(app);
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}

async fn ask(app: &AppHandle, conn: &str, v: Value) -> R<Value> {
    let r = host::request(app, conn, v).await?;
    if r["t"] == "err" { Err(err_text(&r)) } else { Ok(r) }
}

// ---------------------------------------------------------------- opening messages

fn aad(room: &str, epoch: i64, id: &str, account: &str, device: &str) -> String {
    format!("{room}|{epoch}|{id}|{account}|{device}")
}

/// Of what is added to a message later.
fn extra_aad(room: &str, epoch: i64, id: &str, account: &str, device: &str) -> String {
    format!("{}|extra", aad(room, epoch, id, account, device))
}

fn key_ctx(room: &str, epoch: i64) -> String {
    format!("{room}|{epoch}")
}

/// Reads a message as the server sent it, decrypting it if its key is here.
fn read_msg(st: &Chat, conn: &str, room: &str, m: &Value) -> Msg {
    let body = &m["body"];
    let mut out = Msg {
        id: text(&m["id"]),
        seq: m["seq"].as_i64().unwrap_or(0),
        rev: m["rev"].as_i64().unwrap_or(0),
        kind: text(&m["kind"]),
        from: text(&m["from"]),
        from_name: text(&m["from_name"]),
        ts: m["ts"].as_i64().unwrap_or(0),
        files_expired: m["files_expired"] == true,
        deleted: m["deleted"] == true,
        sys: text(&body["sys"]),
        ..Default::default()
    };
    if out.deleted {
        return out;
    }
    let plain = if body["enc"].is_null() || body["enc"] == "none" {
        Some(body.clone())
    } else {
        let epoch = body["epoch"].as_i64().unwrap_or(0);
        st.key(conn, room, epoch).and_then(|k| {
            let aad = aad(room, epoch, &out.id, &out.from, m["from_device"].as_str().unwrap_or(""));
            e2ee::open_json(&k, &aad, body["nonce"].as_str()?, body["data"].as_str()?)
        })
    };
    let Some(p) = plain else {
        out.locked = true;
        out.raw = m.clone();
        return out;
    };
    let extra = &m["extra"];
    if extra.is_object() {
        let p = if extra["enc"] == "none" {
            Some(extra.clone())
        } else {
            let epoch = extra["epoch"].as_i64().unwrap_or(0);
            st.key(conn, room, epoch).and_then(|k| {
                let aad = extra_aad(room, epoch, &out.id, &out.from, m["from_device"].as_str().unwrap_or(""));
                e2ee::open_json(&k, &aad, extra["nonce"].as_str()?, extra["data"].as_str()?)
            })
        };
        out.preview = p.map(|p| preview::clean(&p["preview"])).unwrap_or_default();
    }
    out.text = text(&p["text"]);
    out.fk = text(&p["fk"]);
    out.reply = p["reply"].clone();
    let strings = |v: &Value| -> Vec<String> { v.as_array().into_iter().flatten().map(text).collect() };
    if out.kind == "sys" {
        out.names = strings(&p["names"]);
        return out;
    }
    let names = strings(&p["names"]);
    out.files = m["files"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(i, f)| {
            let size = f["size"].as_u64().unwrap_or(0);
            let mut v = json!({ "name": names.get(i).filter(|n| !n.is_empty()).cloned().unwrap_or(format!("file{}", i + 1)),
                    "size": if out.fk.is_empty() { size } else { e2ee::plain_len(size) } });
            let poster = preview::picture(&p["posters"][i.to_string()], POSTER_MAX);
            if !poster.is_empty() {
                v["poster"] = json!(poster);
            }
            v
        })
        .collect();
    out
}

/// The room's `name` or `alias`; `None` while its key is not here.
fn read_name(st: &Chat, conn: &str, view: &Value, which: &str) -> Option<String> {
    let n = &view[which];
    if n.is_null() {
        return Some(String::new());
    }
    if let Some(s) = n.as_str() {
        return Some(s.to_string());
    }
    let (room, epoch) = (view["id"].as_str()?, n["epoch"].as_i64()?);
    let k = st.key(conn, room, epoch)?;
    e2ee::open_json(&k, &format!("{room}|{epoch}|{which}"), n["nonce"].as_str()?, n["data"].as_str()?).map(|v| text(&v["name"]))
}

/// Puts a changed message in its place.
fn put(r: &mut Room, m: Msg) {
    if m.seq <= r.gone() {
        return;
    }
    match r.msgs.binary_search_by_key(&m.seq, |x| x.seq) {
        Ok(i) => r.msgs[i] = m,
        // Older than what is loaded: it comes with its page.
        Err(0) if r.more && !r.msgs.is_empty() => {}
        Err(i) => r.msgs.insert(i, m),
    }
}

fn set_view(st: &Chat, conn: &str, view: Value) {
    let id = text(&view["id"]);
    let title = read_name(st, conn, &view, "name");
    let alias = read_name(st, conn, &view, "alias");
    let mut rooms = st.rooms.lock().unwrap();
    let i = rooms.iter().position(|r| r.conn == conn && r.view["id"] == id.as_str());
    let i = i.unwrap_or_else(|| {
        rooms.push(Room { conn: conn.into(), more: true, ..Default::default() });
        rooms.len() - 1
    });
    rooms[i].view = view;
    // A name whose key is not here yet keeps its old text.
    if let Some(t) = title {
        rooms[i].title = t;
    }
    if let Some(a) = alias {
        rooms[i].alias = a;
    }
    rooms[i].forget_cleared();
}

// ---------------------------------------------------------------- following the server

/// After logging on: the rooms, their keys, and what others are missing.
pub async fn online(app: &AppHandle, conn: &str) {
    if !host::supported(app, conn) || refresh(app, conn).await.is_err() {
        return;
    }
    load_keys(app, conn, "").await;
    share_keys(app, conn).await;
    // Rooms already open in a window catch up.
    let behind: Vec<String> = {
        let st = state(app);
        let rooms = st.rooms.lock().unwrap();
        rooms
            .iter()
            .filter(|r| r.conn == conn && r.loaded && r.view["rev"].as_i64().unwrap_or(0) > r.synced)
            .map(|r| text(&r.view["id"]))
            .collect()
    };
    for room in behind {
        let _ = sync(app, conn, &room).await;
    }
    changed(app, conn, "");
    index(app, conn);
}

/// Fetches what history.rs lacks of this connection's rooms, in the background: what
/// changed first, then page after page of what is older. Each message is asked for once.
fn index(app: &AppHandle, conn: &str) {
    {
        let st = state(app);
        let mut busy = st.indexing.lock().unwrap();
        if let Some(again) = busy.get_mut(conn) {
            *again = true;
            return;
        }
        busy.insert(conn.into(), false);
    }
    let (app, conn) = (app.clone(), conn.to_string());
    tauri::async_runtime::spawn(async move {
        loop {
            let days = host::policy(&app, &conn)["chat"]["text_days"].as_i64().unwrap_or(0);
            if days > 0 {
                past(&app).drop_before(&conn, host::now() - days * 86_400_000);
            }
            let mut rooms: Vec<(i64, String)> = {
                let st = state(&app);
                let rooms = st.rooms.lock().unwrap();
                rooms.iter().filter(|r| r.conn == conn).map(|r| (-r.view["last"]["ts"].as_i64().unwrap_or(0), text(&r.view["id"]))).collect()
            };
            rooms.sort();
            let mut whole = true;
            for (_, room) in &rooms {
                whole &= index_room(&app, &conn, room).await.is_ok();
            }
            let st = state(&app);
            let mut busy = st.indexing.lock().unwrap();
            // Offline: the next log-on goes on where this stopped.
            if busy.get(&conn) != Some(&true) || !whole {
                busy.remove(&conn);
                return;
            }
            busy.insert(conn.clone(), false);
        }
    });
}

async fn index_room(app: &AppHandle, conn: &str, room: &str) -> R<()> {
    loop {
        let st = state(app);
        let (rev, gone) = st.room(conn, room, |r| (r.view["rev"].as_i64().unwrap_or(0), r.gone())).ok_or("")?;
        let have = past(app).extent(conn, room);
        let mut req = json!({ "t": "chat_history", "room": room, "limit": 200 });
        match have {
            Some(e) if e.synced < rev => req["since"] = json!(e.synced),
            Some(e) if e.done || e.low <= gone + 1 => return Ok(()),
            Some(e) => {
                tokio::time::sleep(INDEX_PAUSE).await;
                req["before"] = json!(e.low);
            }
            None => {}
        }
        let r = ask(app, conn, req.clone()).await?;
        let more = r["more"] == true;
        let all: Vec<Msg> = r["list"].as_array().into_iter().flatten().map(|m| read_msg(&st, conn, room, m)).collect();
        // Deleted here, or left, in the meantime.
        let gone = st.room(conn, room, |r| r.gone()).ok_or("")?;
        let keep: Vec<Msg> = all.iter().filter(|m| m.seq > gone).cloned().collect();
        past(app).put(conn, room, &keep);
        let low = all.iter().map(|m| m.seq).min();
        let last = all.iter().map(|m| m.rev).max().unwrap_or(0);
        let now = match have {
            None => Extent { low: low.unwrap_or(0), synced: rev, done: !more },
            Some(e) if !req["since"].is_null() => Extent { synced: if more { last } else { rev.max(last) }, ..past(app).extent(conn, room).unwrap_or(e) },
            Some(e) => Extent { low: low.unwrap_or(0), done: !more, ..past(app).extent(conn, room).unwrap_or(e) },
        };
        past(app).set_extent(conn, room, now);
    }
}

/// The room list again.
async fn refresh(app: &AppHandle, conn: &str) -> R<()> {
    let r = ask(app, conn, json!({ "t": "rooms" })).await?;
    let st = state(app);
    let list = r["list"].as_array().cloned().unwrap_or_default();
    let gone: Vec<Room> = {
        let mut rooms = st.rooms.lock().unwrap();
        let (gone, keep) = std::mem::take(&mut *rooms).into_iter().partition(|r| r.conn == conn && !list.iter().any(|v| v["id"] == r.view["id"]));
        *rooms = keep;
        gone
    };
    for r in &gone {
        drop_files(app, r);
        past(app).drop_room(conn, r.view["id"].as_str().unwrap_or(""));
    }
    for v in list {
        set_view(&st, conn, v);
    }
    changed(app, conn, "");
    Ok(())
}

/// The connection was removed.
pub fn forget(app: &AppHandle, conn: &str) {
    let gone: Vec<Room> = {
        let st = state(app);
        let mut rooms = st.rooms.lock().unwrap();
        let (gone, keep) = std::mem::take(&mut *rooms).into_iter().partition(|r| r.conn == conn);
        *rooms = keep;
        gone
    };
    for r in &gone {
        drop_files(app, r);
    }
    past(app).drop_conn(conn);
    changed(app, conn, "");
}

fn drop_files(app: &AppHandle, r: &Room) {
    for m in r.msgs.iter().filter(|m| !m.files.is_empty()) {
        let _ = std::fs::remove_dir_all(cache_dir(app, &m.id));
    }
}

/// Fetches what changed since `synced` (or the newest page the first time).
async fn sync(app: &AppHandle, conn: &str, room: &str) -> R<()> {
    let st = state(app);
    let _one = st.syncing.lock().await;
    loop {
        let (loaded, synced) = st.room(conn, room, |r| (r.loaded, r.synced)).ok_or("없는 채팅방입니다")?;
        let first = !loaded;
        let mut req = json!({ "t": "chat_history", "room": room, "limit": if first { PAGE } else { 200 } });
        if !first {
            req["since"] = json!(synced);
        }
        // Read before the page, so nothing between the two is taken for seen.
        let rev = st.room(conn, room, |r| r.view["rev"].as_i64().unwrap_or(0)).unwrap_or(0);
        let r = ask(app, conn, req).await?;
        let msgs: Vec<Msg> = r["list"].as_array().into_iter().flatten().map(|m| read_msg(&st, conn, room, m)).collect();
        let last = msgs.iter().map(|m| m.rev).max().unwrap_or(0);
        for m in msgs.iter().filter(|m| m.deleted) {
            let _ = std::fs::remove_dir_all(cache_dir(app, &m.id));
        }
        past(app).put(conn, room, &msgs);
        let more = r["more"] == true;
        st.room(conn, room, |r| {
            if first {
                r.msgs = msgs;
                // Nothing older is wanted where this device's part begins.
                r.more = more && r.msgs.first().is_some_and(|m| m.seq > r.gone() + 1);
                r.forget_cleared();
                r.loaded = true;
                r.synced = rev.max(last);
            } else {
                for m in msgs {
                    put(r, m);
                }
                r.synced = if more { last } else { rev.max(last).max(synced) };
            }
        });
        if first || !more {
            break;
        }
    }
    changed(app, conn, room);
    Ok(())
}

/// Something the server told this connection.
pub async fn event(app: &AppHandle, conn: &str, f: &Value) {
    let st = state(app);
    let room = text(&f["room"]);
    match f["e"].as_str().unwrap_or("") {
        "chat" => {
            let m = &f["msg"];
            let mut msg = read_msg(&st, conn, &room, m);
            if msg.locked && host::supported(app, conn) {
                // Its key was made a moment ago.
                load_keys(app, conn, &room).await;
                msg = read_msg(&st, conn, &room, m);
            }
            if msg.deleted {
                let _ = std::fs::remove_dir_all(cache_dir(app, &msg.id));
            }
            past(app).put(conn, &room, std::slice::from_ref(&msg));
            if !past(app).saw(conn, &room, msg.rev) {
                index(app, conn);
            }
            let mine = msg.from == host::account(app, conn);
            let fresh = msg.kind == "msg" && !msg.deleted && msg.seq == msg.rev;
            let found = st.room(conn, &room, |r| {
                let known = r.view["rev"].as_i64().unwrap_or(0) >= msg.rev;
                r.view["rev"] = json!(msg.rev.max(r.view["rev"].as_i64().unwrap_or(0)));
                if msg.seq >= r.view["last"]["seq"].as_i64().unwrap_or(0) {
                    r.view["last"] = m.clone();
                    if let Some(l) = r.view["last"].as_object_mut() {
                        l.remove("extra"); // the list does not show it
                    }
                }
                if fresh && !known {
                    if mine {
                        r.view["unread"] = json!(0);
                    } else {
                        r.view["unread"] = json!(r.view["unread"].as_i64().unwrap_or(0) + 1);
                    }
                }
                let next = r.loaded && msg.rev == r.synced + 1;
                if next {
                    put(r, msg.clone());
                    r.synced = msg.rev;
                }
                (r.loaded && msg.rev > r.synced, known, r.view["muted"] == true, if r.alias.is_empty() { r.title.clone() } else { r.alias.clone() }, r.view["kind"] == "group")
            });
            match found {
                None => {
                    let _ = refresh(app, conn).await;
                }
                Some((gap, known, muted, title, group)) => {
                    if gap {
                        let _ = sync(app, conn, &room).await;
                    }
                    changed(app, conn, &room);
                    if fresh && !known && !mine && !muted {
                        host::incoming(app, conn, &room, if group { &title } else { "" }, &msg);
                    }
                }
            }
        }
        "room" => {
            let v = f["room"].clone();
            let id = text(&v["id"]);
            set_view(&st, conn, v);
            let behind = st.room(conn, &id, |r| r.loaded && r.view["rev"].as_i64().unwrap_or(0) > r.synced);
            if behind == Some(true) {
                let _ = sync(app, conn, &id).await;
            }
            changed(app, conn, &id);
        }
        "room_gone" => {
            let gone: Option<Room> = {
                let mut rooms = st.rooms.lock().unwrap();
                rooms.iter().position(|r| r.conn == conn && r.view["id"] == room.as_str()).map(|i| rooms.remove(i))
            };
            if let Some(r) = gone {
                drop_files(app, &r);
            }
            past(app).drop_room(conn, &room);
            changed(app, conn, &room);
        }
        "room_cleared" => {
            let upto = f["upto"].as_i64().unwrap_or(0);
            let old = st.room(conn, &room, |r| {
                let old = r.clone();
                r.view["cleared"] = json!(upto);
                r.view["unread"] = json!(0);
                r.forget_cleared();
                r.more = false;
                old
            });
            if let Some(o) = old {
                drop_files(app, &o);
            }
            past(app).drop_until(conn, &room, upto);
            changed(app, conn, &room);
        }
        "chat_read" => {
            let me = host::account(app, conn);
            st.room(conn, &room, |r| {
                for m in r.view["members"].as_array_mut().into_iter().flatten() {
                    if m["account"] == f["account"] {
                        m["read"] = f["read"].clone();
                    }
                }
                if f["account"] == me.as_str() {
                    r.view["read"] = f["read"].clone();
                    if f["read"].as_i64() >= r.view["last"]["seq"].as_i64() {
                        r.view["unread"] = json!(0);
                    }
                }
            });
            changed(app, conn, &room);
        }
        "chat_typing" => {
            let _ = app.emit("chat-typing", json!({ "conn": conn, "room": room, "account": f["account"] }));
        }
        "chat_want" => share_keys(app, conn).await,
        "chat_keys" => load_keys(app, conn, &room).await,
        _ => {}
    }
}

// ---------------------------------------------------------------- room keys

/// Fetches and unwraps this device's keys, then opens what was waiting for them.
async fn load_keys(app: &AppHandle, conn: &str, room: &str) {
    let Some((secret, _)) = host::keypair(app, conn) else { return };
    let Ok(r) = ask(app, conn, json!({ "t": "chat_keys", "room": room })).await else { return };
    let st = state(app);
    let mut got = false;
    for k in r["list"].as_array().into_iter().flatten() {
        let (id, epoch) = (text(&k["room"]), k["epoch"].as_i64().unwrap_or(0));
        if st.key(conn, &id, epoch).is_some() {
            continue;
        }
        let w = k["key"].as_str().unwrap_or("");
        // From a device whose key we know, it must be that key.
        let known = host::pinned(app, conn, k["from_device"].as_str().unwrap_or(""));
        let honest = known.is_none_or(|p| p == e2ee::wrapped_by(w));
        match e2ee::unwrap(w, &key_ctx(&id, epoch), &secret) {
            Ok(key) if honest => {
                st.keys.lock().unwrap().insert((conn.into(), id, epoch), key);
                got = true;
            }
            _ => {
                let _ = ask(app, conn, json!({ "t": "chat_key_drop", "room": id, "epoch": epoch })).await;
            }
        }
    }
    if !got {
        return;
    }
    let views: Vec<Value> = st.rooms.lock().unwrap().iter().filter(|r| r.conn == conn).map(|r| r.view.clone()).collect();
    for v in views {
        let id = text(&v["id"]);
        let (title, alias) = (read_name(&st, conn, &v, "name"), read_name(&st, conn, &v, "alias"));
        let locked: Vec<Value> = st.room(conn, &id, |r| r.msgs.iter().filter(|m| m.locked).map(|m| m.raw.clone()).collect()).unwrap_or_default();
        let open: Vec<Msg> = locked.iter().map(|m| read_msg(&st, conn, &id, m)).filter(|m| !m.locked).collect();
        st.room(conn, &id, |r| {
            if let Some(t) = title {
                r.title = t;
            }
            if let Some(a) = alias {
                r.alias = a;
            }
            for m in open {
                put(r, m);
            }
        });
    }
    for (room, m) in past(app).locked(conn) {
        let m = read_msg(&st, conn, &room, &m.raw);
        if !m.locked {
            past(app).put(conn, &room, &[m]);
        }
    }
    changed(app, conn, room);
    changed(app, conn, "");
}

/// Wraps `key` for devices given as (account, device); ones whose key is unknown, or
/// changed and not yet accepted by the user, are left out.
fn wrap_for(app: &AppHandle, conn: &str, ctx: &str, key: &e2ee::Key, devices: &[(String, String)]) -> R<Value> {
    let (secret, public) = host::keypair(app, conn).ok_or("기기 키가 없습니다")?;
    let mut out = json!({});
    for (account, device) in devices {
        if let Some((pk, false)) = host::device_key(app, conn, account, device) {
            if let Ok(w) = e2ee::wrap(key, ctx, &pk, &secret, &public) {
                out[device] = json!(w);
            }
        }
    }
    Ok(out)
}

/// Gives members' devices the keys they lack and this device has: that is how a new
/// device, or someone invited, gets to read what was said before.
async fn share_keys(app: &AppHandle, conn: &str) {
    if host::keypair(app, conn).is_none() {
        return;
    }
    let st = state(app);
    let _one = st.sharing.lock().await;
    let Ok(r) = ask(app, conn, json!({ "t": "chat_missing" })).await else { return };
    let mut want: HashMap<(String, i64), Vec<(String, String)>> = HashMap::new();
    for m in r["list"].as_array().into_iter().flatten() {
        want.entry((text(&m["room"]), m["epoch"].as_i64().unwrap_or(0))).or_default().push((text(&m["account"]), text(&m["device"])));
    }
    for ((room, epoch), devices) in want {
        let Some(key) = st.key(conn, &room, epoch) else { continue };
        let Ok(keys) = wrap_for(app, conn, &key_ctx(&room, epoch), &key, &devices) else { continue };
        if keys.as_object().is_some_and(|k| !k.is_empty()) {
            let _ = ask(app, conn, json!({ "t": "chat_key_put", "room": room, "epoch": epoch, "keys": keys })).await;
        }
    }
}

/// The key to send with, making the room's next one when needed: (epoch, key).
async fn sending_key(app: &AppHandle, conn: &str, room: &str) -> R<(i64, e2ee::Key)> {
    let st = state(app);
    for _ in 0..4 {
        let (epoch, rekey, title, name) = st
            .room(conn, room, |r| (r.view["epoch"].as_i64().unwrap_or(0), r.view["rekey"] == true, r.title.clone(), r.view["name"].clone()))
            .ok_or("없는 채팅방입니다")?;
        if epoch > 0 && !rekey {
            if let Some(k) = st.key(conn, room, epoch) {
                return Ok((epoch, k));
            }
            load_keys(app, conn, room).await;
            if let Some(k) = st.key(conn, room, epoch) {
                return Ok((epoch, k));
            }
        }
        host::sync_contacts(app, conn).await;
        let members = st.room(conn, room, |r| r.view["members"].clone()).unwrap_or_default();
        let accounts: Vec<String> = members.as_array().into_iter().flatten().map(|m| text(&m["account"])).collect();
        let devices = host::devices(app, conn, &accounts);
        let key: e2ee::Key = rand::random();
        let next = epoch + 1;
        let mut keys = wrap_for(app, conn, &key_ctx(room, next), &key, &devices)?;
        // Our own copy does not depend on what the contacts say.
        let (secret, public) = host::keypair(app, conn).ok_or("기기 키가 없습니다")?;
        keys[host::device(app)] = json!(e2ee::wrap(&key, &key_ctx(room, next), &public, &secret, &public)?);
        let r = host::request(app, conn, json!({ "t": "chat_key_put", "room": room, "epoch": next, "create": true, "keys": keys })).await?;
        if r["t"] == "err" && r["code"] != "epoch" {
            return Err(err_text(&r));
        }
        if r["t"] != "err" {
            st.keys.lock().unwrap().insert((conn.into(), room.into(), next), key);
            st.room(conn, room, |r| {
                r.view["epoch"] = json!(next);
                r.view["rekey"] = json!(false);
            });
            // The name goes under the new key too, for people who only have that one.
            if name.is_object() && !title.is_empty() {
                let name = seal_name(room, next, &key, "name", &title)?;
                let _ = ask(app, conn, json!({ "t": "room_rename", "room": room, "name": name, "quiet": true })).await;
            }
            return Ok((next, key));
        }
        refresh(app, conn).await?;
    }
    Err("채팅방의 보안 키를 준비하지 못했습니다. 다시 시도하세요".into())
}

fn seal_name(room: &str, epoch: i64, key: &e2ee::Key, which: &str, name: &str) -> R<Value> {
    let (nonce, data) = e2ee::seal_json(key, &format!("{room}|{epoch}|{which}"), &json!({ "name": name }))?;
    Ok(json!({ "enc": ALG, "epoch": epoch, "nonce": nonce, "data": data }))
}

// ---------------------------------------------------------------- commands: rooms

/// Connections and whether they can chat, for the "new chat" dialog and hints.
#[tauri::command]
pub fn chat_status(app: AppHandle) -> Vec<Value> {
    host::conns(&app)
        .into_iter()
        .map(|(id, label)| {
            json!({ "online": host::online(&app, &id), "chat": host::supported(&app, &id), "me": host::account(&app, &id),
                    "e2ee": host::secure(&app, &id), "id": id, "label": label })
        })
        .collect()
}

/// Every room, the latest first, without its messages.
#[tauri::command]
pub fn chat_rooms(app: AppHandle) -> Vec<Value> {
    let st = state(&app);
    let rooms = st.rooms.lock().unwrap().clone();
    let known = host::conns(&app);
    let mut out: Vec<Value> = rooms
        .iter()
        .filter(|r| known.iter().any(|c| c.0 == r.conn))
        .map(|r| {
            let mut v = r.view.clone();
            let mine = host::account(&app, &r.conn);
            let deleted = r.gone();
            let last = Some(&r.view["last"]).filter(|l| l["seq"].as_i64().unwrap_or(0) > deleted).unwrap_or(&Value::Null);
            let ts = last["ts"].as_i64().or(r.view["created"].as_i64()).unwrap_or(0);
            v["conn"] = json!(r.conn);
            v["name"] = json!(if r.alias.is_empty() { &r.title } else { &r.alias });
            v["me"] = json!(mine);
            // Not listed: deleted and quiet since, or someone only opened a chat with us.
            v["hidden"] = json!(last.is_null() && (deleted > 0 || (r.view["kind"] == "direct" && r.view["created_by"] != mine.as_str())));
            v["ts"] = json!(ts);
            v["last"] = if last.is_null() { Value::Null } else { shown(&read_msg(&st, &r.conn, r.view["id"].as_str().unwrap_or(""), last)) };
            v
        })
        .collect();
    out.sort_by_key(|v| -v["ts"].as_i64().unwrap_or(0));
    out
}

/// Also without a connection: as last known.
#[allow(dead_code)] // not on phones
pub fn has_unread(app: &AppHandle, conn: &str, room: &str) -> bool {
    state(app).rooms.lock().unwrap().iter().any(|r| r.conn == conn && r.view["id"] == room && r.view["unread"].as_i64().unwrap_or(0) > 0)
}

/// Unread messages in rooms that are not muted.
#[allow(dead_code)] // on phones the page counts
pub fn unread(app: &AppHandle) -> i64 {
    let st = state(app);
    let known = host::conns(app);
    let rooms = st.rooms.lock().unwrap();
    rooms.iter().filter(|r| r.view["muted"] != true && known.iter().any(|c| c.0 == r.conn)).map(|r| r.view["unread"].as_i64().unwrap_or(0)).sum()
}

/// A message for the page, without what only this side needs.
fn shown(m: &Msg) -> Value {
    let mut v = json!(m);
    if let Some(o) = v.as_object_mut() {
        o.remove("raw");
        o.remove("fk");
    }
    v
}

fn page(app: &AppHandle, conn: &str, room: &str) -> R<Value> {
    // What the server deleted by policy goes here too.
    let days = host::policy(app, conn)["chat"]["text_days"].as_i64().unwrap_or(0);
    let oldest = if days > 0 { host::now() - days * 86_400_000 } else { 0 };
    state(app)
        .room(conn, room, |r| {
            r.msgs.retain(|m| m.ts >= oldest);
            json!({ "msgs": r.msgs.iter().map(shown).collect::<Vec<_>>(), "more": r.more, "loaded": r.loaded })
        })
        .ok_or_else(|| "없는 채팅방입니다".into())
}

/// The loaded part of a room, up to date if the server can be reached.
#[tauri::command]
pub async fn chat_open(app: AppHandle, conn: String, room: String) -> R<Value> {
    let behind = state(&app).room(&conn, &room, |r| !r.loaded || r.view["rev"].as_i64().unwrap_or(0) > r.synced);
    if behind == Some(true) && host::online(&app, &conn) {
        sync(&app, &conn, &room).await?;
    }
    page(&app, &conn, &room)
}

/// What is loaded, without asking the server.
#[tauri::command]
pub fn chat_messages(app: AppHandle, conn: String, room: String) -> R<Value> {
    page(&app, &conn, &room)
}

#[tauri::command]
pub async fn chat_older(app: AppHandle, conn: String, room: String) -> R<Value> {
    let st = state(&app);
    let before = st.room(&conn, &room, |r| r.msgs.first().map(|m| m.seq)).flatten();
    if let Some(before) = before {
        let r = ask(&app, &conn, json!({ "t": "chat_history", "room": room, "before": before, "limit": PAGE })).await?;
        let msgs: Vec<Msg> = r["list"].as_array().into_iter().flatten().map(|m| read_msg(&st, &conn, &room, m)).collect();
        past(&app).put(&conn, &room, &msgs);
        st.room(&conn, &room, |x| {
            x.more = false;
            for m in msgs {
                put(x, m);
            }
            x.more = r["more"] == true && x.msgs.first().is_some_and(|m| m.seq > x.gone() + 1);
        });
    }
    page(&app, &conn, &room)
}

#[tauri::command]
pub async fn chat_create(app: AppHandle, conn: String, members: Vec<String>, name: String, direct: bool) -> R<String> {
    let secure = host::secure(&app, &conn);
    let mut req = json!({ "t": "room_create", "kind": if direct { "direct" } else { "group" }, "members": members });
    if !secure {
        req["name"] = json!(name);
    }
    let r = ask(&app, &conn, req).await?;
    let id = text(&r["room"]["id"]);
    set_view(&state(&app), &conn, r["room"].clone());
    if secure && !direct && !name.trim().is_empty() {
        rename(&app, &conn, &id, name.trim(), true).await?;
    }
    changed(&app, &conn, &id);
    Ok(id)
}

async fn rename(app: &AppHandle, conn: &str, room: &str, name: &str, quiet: bool) -> R<()> {
    let v = name_value(app, conn, room, "name", name).await?;
    ask(app, conn, json!({ "t": "room_rename", "room": room, "name": v, "quiet": quiet })).await?;
    Ok(())
}

/// A name as the server may see it.
async fn name_value(app: &AppHandle, conn: &str, room: &str, which: &str, name: &str) -> R<Value> {
    if !host::secure(app, conn) || name.is_empty() {
        return Ok(json!(name));
    }
    let (epoch, key) = sending_key(app, conn, room).await?;
    seal_name(room, epoch, &key, which, name)
}

#[tauri::command]
pub async fn chat_rename(app: AppHandle, conn: String, room: String, name: String) -> R<()> {
    rename(&app, &conn, &room, name.trim(), false).await
}

/// What the user alone calls the room, on all their devices.
#[tauri::command]
pub async fn chat_alias(app: AppHandle, conn: String, room: String, name: String) -> R<()> {
    let v = name_value(&app, &conn, &room, "alias", name.trim()).await?;
    ask(&app, &conn, json!({ "t": "room_alias", "room": room, "name": v })).await.map(|_| ())
}

/// Deletes the conversation for the user, here or (`everywhere`) on all their devices.
/// The others keep it, and the room comes back with the next message.
#[tauri::command]
pub async fn chat_clear(app: AppHandle, conn: String, room: String, everywhere: bool) -> R<()> {
    if everywhere {
        return ask(&app, &conn, json!({ "t": "room_clear", "room": room })).await.map(|_| ());
    }
    let old = state(&app).room(&conn, &room, |r| {
        let old = r.clone();
        r.cleared = r.view["rev"].as_i64().unwrap_or(0);
        r.view["unread"] = json!(0);
        r.forget_cleared();
        r.more = false;
        old
    });
    let old = old.ok_or("없는 채팅방입니다")?;
    drop_files(&app, &old);
    past(&app).drop_until(&conn, &room, old.view["rev"].as_i64().unwrap_or(0));
    changed(&app, &conn, &room);
    let _ = ask(&app, &conn, json!({ "t": "chat_read", "room": room, "seq": old.view["rev"] })).await;
    Ok(())
}

/// The user's name where devices do not matter: chats and lists of people.
#[tauri::command]
pub async fn chat_account_name(app: AppHandle, conn: String, name: String) -> R<()> {
    ask(&app, &conn, json!({ "t": "account_name", "name": name.trim() })).await.map(|_| ())
}

#[tauri::command]
pub async fn chat_invite(app: AppHandle, conn: String, room: String, members: Vec<String>) -> R<()> {
    let r = ask(&app, &conn, json!({ "t": "room_invite", "room": room, "members": members })).await?;
    set_view(&state(&app), &conn, r["room"].clone());
    host::sync_contacts(&app, &conn).await;
    share_keys(&app, &conn).await;
    changed(&app, &conn, &room);
    Ok(())
}

#[tauri::command]
pub async fn chat_leave(app: AppHandle, conn: String, room: String) -> R<()> {
    ask(&app, &conn, json!({ "t": "room_leave", "room": room })).await.map(|_| ())
}

#[tauri::command]
pub async fn chat_mute(app: AppHandle, conn: String, room: String, on: bool) -> R<()> {
    ask(&app, &conn, json!({ "t": "room_mute", "room": room, "on": on })).await.map(|_| ())
}

#[tauri::command]
pub async fn chat_read(app: AppHandle, conn: String, room: String, seq: i64) -> R<()> {
    ask(&app, &conn, json!({ "t": "chat_read", "room": room, "seq": seq })).await.map(|_| ())
}

#[tauri::command]
pub async fn chat_typing(app: AppHandle, conn: String, room: String) -> R<()> {
    ask(&app, &conn, json!({ "t": "chat_typing", "room": room })).await.map(|_| ())
}

#[tauri::command]
pub async fn chat_delete(app: AppHandle, conn: String, room: String, id: String) -> R<()> {
    ask(&app, &conn, json!({ "t": "chat_delete", "room": room, "id": id })).await.map(|_| ())
}

// ---------------------------------------------------------------- commands: looking back

/// Messages with all the words of `q`, the latest first, in one room or (both empty) in
/// all; `before`: older than this time. Only what is on this device.
#[tauri::command]
pub async fn chat_search(app: AppHandle, conn: String, room: String, q: String, before: Option<i64>) -> Vec<Value> {
    let known: HashSet<String> = host::conns(&app).into_iter().map(|c| c.0).collect();
    let found = past(&app).search(&conn, &room, &q, before.unwrap_or(i64::MAX), 60);
    found.iter().filter(|(c, ..)| known.contains(c)).map(|(c, r, m)| history::hit(c, r, m)).collect()
}

/// Messages around one, given by `id` or `seq`: {seq, msgs, older, newer}.
#[tauri::command]
pub async fn chat_around(app: AppHandle, conn: String, room: String, id: Option<String>, seq: Option<i64>, before: usize, after: usize) -> R<Value> {
    let h = past(&app);
    let seq = match id {
        Some(id) => h.find(&conn, &room, &id).map(|m| m.seq).ok_or("이 기기에 아직 내려받지 않은 메시지입니다")?,
        None => seq.unwrap_or(i64::MAX - 1),
    };
    let (msgs, older, newer) = h.around(&conn, &room, seq, before.min(200), after.min(200));
    Ok(json!({ "seq": seq, "msgs": msgs.iter().map(shown).collect::<Vec<_>>(), "older": older, "newer": newer }))
}

/// Messages with pictures ("image"), videos ("video") or links ("link"), the latest first:
/// {msgs, more, all}; `all`: the whole conversation is on this device.
#[tauri::command]
pub async fn chat_media(app: AppHandle, conn: String, room: String, kind: String, before: Option<i64>) -> Value {
    const N: usize = 60;
    let h = past(&app);
    let mut msgs = h.media(&conn, &room, &kind, before.unwrap_or(i64::MAX), N + 1);
    let more = msgs.len() > N;
    msgs.truncate(N);
    // The server drops attachments after a time.
    let days = host::policy(&app, &conn)["chat"]["files_days"].as_i64().unwrap_or(0);
    let oldest = if days > 0 && kind != "link" { host::now() - days * 86_400_000 } else { 0 };
    let list: Vec<Value> = msgs.iter().filter(|m| m.ts >= oldest || cache_dir(&app, &m.id).is_dir()).map(shown).collect();
    json!({ "msgs": list, "more": more, "all": h.extent(&conn, &room).is_some_and(|e| e.done) })
}

/// A link is being written: its preview is made meanwhile.
#[tauri::command]
pub async fn chat_link_ahead(app: AppHandle, text: String) {
    if host::link_previews(&app) {
        if let Some(u) = preview::links(&text).first() {
            preview::get(u).await;
        }
    }
}

/// Saves several attachments of a message at once. Returns where (computers).
#[tauri::command]
pub async fn chat_save_all(app: AppHandle, conn: String, room: String, id: String, idxs: Vec<usize>) -> R<String> {
    let mut paths = Vec::new();
    for (n, idx) in idxs.iter().enumerate() {
        paths.push(fetch(&app, &conn, &room, &id, *idx).await?);
        let _ = app.emit("chat-progress", json!({ "id": format!("{id}/all"), "done": n + 1, "total": idxs.len() }));
    }
    host::save_files(&app, &paths).await
}

// ---------------------------------------------------------------- commands: messages

#[derive(Deserialize)]
pub struct Outgoing {
    conn: String,
    room: String,
    /// Chosen by the page; sending it again after a lost answer does not send twice.
    id: String,
    text: String,
    /// Paths on a computer, staged files on a phone.
    files: Vec<String>,
    #[serde(default)]
    reply: Value,
    /// Stills of the videos among the files: {index: data URL}.
    #[serde(default)]
    posters: Value,
}

#[tauri::command]
pub async fn chat_send(app: AppHandle, msg: Outgoing) -> R<()> {
    if msg.text.trim().is_empty() && msg.files.is_empty() {
        return Err("내용을 입력하세요".into());
    }
    #[allow(clippy::let_unit_value)] // on phones
    let _busy = host::busy();
    let files = host::gather(&app, &msg.id, &msg.files).await?;
    let r = send(&app, &msg, &files.list).await;
    files.done(&app, r.is_ok());
    let epoch = r?;
    // The message does not wait for the preview of its link.
    if let Some(url) = preview::links(&msg.text).into_iter().next().filter(|_| host::link_previews(&app) && host::has(&app, &msg.conn, "chat_extra")) {
        tauri::async_runtime::spawn(async move {
            if let Some(p) = preview::get(&url).await {
                let _ = add_preview(&app, &msg, epoch, p).await;
            }
        });
    }
    Ok(())
}

/// Adds a link's preview to a message sent before, under the key of that message.
async fn add_preview(app: &AppHandle, msg: &Outgoing, epoch: i64, preview: Value) -> R<()> {
    let plain = json!({ "preview": preview });
    let extra = if epoch > 0 {
        let key = state(app).key(&msg.conn, &msg.room, epoch).ok_or("")?;
        let aad = extra_aad(&msg.room, epoch, &msg.id, &host::account(app, &msg.conn), &host::device(app));
        let (nonce, data) = e2ee::seal_json(&key, &aad, &plain)?;
        json!({ "enc": ALG, "epoch": epoch, "nonce": nonce, "data": data })
    } else {
        json!({ "enc": "none", "preview": plain["preview"] })
    };
    ask(app, &msg.conn, json!({ "t": "chat_extra", "room": msg.room, "id": msg.id, "extra": extra })).await.map(|_| ())
}

/// Returns the number of the key it went under (0: none).
async fn send(app: &AppHandle, msg: &Outgoing, files: &[(PathBuf, String, u64)]) -> R<i64> {
    let (conn, room) = (&msg.conn, &msg.room);
    let secure = host::secure(app, conn);
    let policy = host::policy(app, conn);
    let max = policy["relay_max_files"].as_u64().unwrap_or(0);
    if files.len() as u64 > max {
        return Err(if max == 0 { "이 서버는 첨부파일을 받지 않습니다".into() } else { format!("첨부파일은 {max}개까지 보낼 수 있습니다") });
    }
    let wire = |n: u64| if secure { e2ee::cipher_len(n) } else { n };
    let max_size = policy["relay_max_file_size"].as_u64().unwrap_or(0);
    if let Some(f) = files.iter().find(|f| wire(f.2) > max_size) {
        return Err(format!("'{}' 파일이 서버 허용 크기({})를 넘습니다", f.1, host::human(max_size)));
    }
    let mut plain = json!({ "text": msg.text, "names": files.iter().map(|f| &f.1).collect::<Vec<_>>() });
    if let Some(p) = posters(&msg.posters, files.len()) {
        plain["posters"] = p;
    }
    if msg.reply.is_object() {
        plain["reply"] = msg.reply.clone();
    }
    let fk: Option<e2ee::Key> = (secure && !files.is_empty()).then(rand::random);
    if let Some(k) = &fk {
        plain["fk"] = json!(B64.encode(k));
    }
    let sizes: Vec<Value> = files.iter().map(|f| json!({ "size": wire(f.2) })).collect();
    let mut answer = Value::Null;
    let mut under = 0;
    for _ in 0..3 {
        let body = if secure {
            let (epoch, key) = sending_key(app, conn, room).await?;
            under = epoch;
            let (nonce, data) = e2ee::seal_json(&key, &aad(room, epoch, &msg.id, &host::account(app, conn), &host::device(app)), &plain)?;
            json!({ "enc": ALG, "epoch": epoch, "nonce": nonce, "data": data })
        } else {
            let mut b = plain.clone();
            b["enc"] = json!("none");
            b
        };
        let req = json!({ "t": "chat_send", "room": room, "id": msg.id, "files": sizes, "body": body });
        answer = if files.is_empty() { host::request(app, conn, req).await? } else { send_files(app, conn, &msg.id, req, files, fk.as_ref()).await? };
        // Someone left meanwhile: the room needs a new key.
        if answer["code"] != "rekey" {
            break;
        }
        refresh(app, conn).await?;
    }
    if answer["t"] != "chat_sent" {
        return Err(err_text(&answer));
    }
    // The server also tells us through an event; whichever comes first counts.
    event(app, conn, &json!({ "e": "chat", "room": room, "msg": answer["msg"] })).await;
    Ok(under)
}

/// Stills of videos that are fit to be sent.
pub fn posters(v: &Value, files: usize) -> Option<Value> {
    let mut out = json!({});
    for i in 0..files.min(20) {
        let p = preview::picture(&v[i.to_string()], POSTER_MAX);
        if !p.is_empty() {
            out[i.to_string()] = json!(p);
        }
    }
    out.as_object().is_some_and(|o| !o.is_empty()).then_some(out)
}

async fn send_files(app: &AppHandle, conn: &str, job: &str, mut req: Value, files: &[(PathBuf, String, u64)], fk: Option<&e2ee::Key>) -> R<Value> {
    req["rid"] = json!("s");
    let mut io = host::transfer(app, conn).await?;
    write_frame(&mut io, &req).await?;
    let ready = read_frame(&mut io, IO_TIMEOUT).await?;
    if ready["t"] != "ready" {
        return Ok(ready);
    }
    let total: u64 = files.iter().map(|f| f.2).sum();
    let mut done = 0u64;
    let mut last = Instant::now();
    let mut buf = vec![0u8; e2ee::CHUNK];
    for (i, (path, _, size)) in files.iter().enumerate() {
        let mut f = tokio::fs::File::open(path).await.map_err(|e| e.to_string())?;
        let mut sealer = fk.map(|k| e2ee::FileSealer::new(k, i));
        let mut left = *size;
        loop {
            let want = left.min(buf.len() as u64) as usize;
            f.read_exact(&mut buf[..want]).await.map_err(|_| "전송 중 파일이 변경되었습니다".to_string())?;
            left -= want as u64;
            let chunk = match sealer.as_mut() {
                Some(s) if left == 0 => s.last(&buf[..want])?,
                Some(s) => s.next(&buf[..want])?,
                None => buf[..want].to_vec(),
            };
            timeout(IO_TIMEOUT, io.write_all(&chunk)).await.map_err(|_| "시간 초과".to_string())?.map_err(|e| e.to_string())?;
            done += want as u64;
            if last.elapsed() > Duration::from_millis(150) {
                last = Instant::now();
                let _ = app.emit("chat-progress", json!({ "id": job, "done": done, "total": total }));
            }
            if left == 0 {
                break;
            }
        }
    }
    io.flush().await.map_err(|e| e.to_string())?;
    read_frame(&mut io, IO_TIMEOUT * 4).await
}

// ---------------------------------------------------------------- commands: attachments

fn cache_dir(app: &AppHandle, id: &str) -> PathBuf {
    let safe: String = id.chars().filter(char::is_ascii_alphanumeric).collect();
    host::dir(app).join("chat-files").join(if safe.is_empty() { "x".into() } else { safe })
}

/// A message among those loaded, or among all that are on this device.
fn find(app: &AppHandle, conn: &str, room: &str, id: &str) -> Option<Msg> {
    let near = state(app).room(conn, room, |r| r.msgs.iter().find(|m| m.id == id).cloned()).flatten();
    near.or_else(|| past(app).find(conn, room, id))
}

/// An attachment on this device, downloaded the first time.
async fn fetch(app: &AppHandle, conn: &str, room: &str, id: &str, idx: usize) -> R<PathBuf> {
    let (name, fk) = find(app, conn, room, id).and_then(|m| Some((text(&m.files.get(idx)?["name"]), m.fk))).ok_or("첨부파일이 없습니다")?;
    let dir = cache_dir(app, id).join(idx.to_string());
    let path = dir.join(host::sanitize(&name));
    if path.is_file() {
        return Ok(path);
    }
    let key: Option<e2ee::Key> = match fk.is_empty() {
        true => None,
        false => Some(B64.decode(&fk).ok().and_then(|b| b.try_into().ok()).ok_or("첨부파일의 키가 올바르지 않습니다")?),
    };
    #[allow(clippy::let_unit_value)]
    let _busy = host::busy();
    let mut io = host::transfer(app, conn).await?;
    write_frame(&mut io, &json!({ "t": "chat_fetch", "rid": "f", "id": id, "idx": idx })).await?;
    let h = read_frame(&mut io, IO_TIMEOUT).await?;
    if h["t"] != "chat_file" {
        return Err(err_text(&h));
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // Two windows may ask for the same picture at once.
    let tmp = dir.join(format!(".{:08x}.part", rand::random::<u32>()));
    let total = h["size"].as_u64().unwrap_or(0);
    let r: R<()> = async {
        let mut f = tokio::fs::File::create(&tmp).await.map_err(|e| e.to_string())?;
        let mut opener = key.as_ref().map(|k| e2ee::FileOpener::new(k, idx));
        let mut buf = vec![0u8; e2ee::CHUNK + 16];
        let mut left = total;
        let mut last = Instant::now();
        while left > 0 {
            let want = left.min(buf.len() as u64) as usize;
            timeout(IO_TIMEOUT, io.read_exact(&mut buf[..want]))
                .await
                .map_err(|_| "시간 초과".to_string())?
                .map_err(|_| "연결이 끊어졌습니다".to_string())?;
            left -= want as u64;
            let data = match opener.as_mut() {
                Some(o) if left == 0 => o.last(&buf[..want])?,
                Some(o) => o.next(&buf[..want])?,
                None => buf[..want].to_vec(),
            };
            f.write_all(&data).await.map_err(|e| e.to_string())?;
            if last.elapsed() > Duration::from_millis(150) {
                last = Instant::now();
                let _ = app.emit("chat-progress", json!({ "id": format!("{id}/{idx}"), "done": total - left, "total": total }));
            }
        }
        f.flush().await.map_err(|e| e.to_string())
    }
    .await;
    if let Err(e) = r {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Opens an attachment, or with `action` "save" copies it to the received files, or
/// shares it (phones). Returns where it is.
#[tauri::command]
pub async fn chat_file(app: AppHandle, conn: String, room: String, id: String, idx: usize, action: String) -> R<String> {
    let p = fetch(&app, &conn, &room, &id, idx).await?;
    host::use_file(&app, &p, &action).await
}

/// A picture as a data URL for the page; with `thumb` small enough for a bubble.
#[tauri::command]
pub async fn chat_picture(app: AppHandle, conn: String, room: String, id: String, idx: usize, thumb: Option<bool>, tile: Option<bool>) -> R<String> {
    let size = find(&app, &conn, &room, &id).and_then(|m| m.files.get(idx)?["size"].as_u64()).ok_or("첨부파일이 없습니다")?;
    if size > PICTURE_MAX {
        return Err("미리 보기에는 너무 큰 그림입니다".into());
    }
    picture(&fetch(&app, &conn, &room, &id, idx).await?, Size::of(thumb, tile)).await
}

/// How large a picture is wanted.
#[derive(Clone, Copy, PartialEq)]
pub enum Size {
    /// For looking at it.
    Full,
    /// For a bubble.
    Thumb,
    /// For a small square in the list of what was shared.
    Tile,
}

impl Size {
    pub fn of(thumb: Option<bool>, tile: Option<bool>) -> Self {
        if tile == Some(true) {
            Self::Tile
        } else if thumb == Some(true) {
            Self::Thumb
        } else {
            Self::Full
        }
    }
}

/// A picture file as a data URL, scaled down to the size wanted or if it is large.
pub async fn picture(p: &Path, want: Size) -> R<String> {
    // Decoded pictures are big: a few at a time.
    static TURNS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let _turn = TURNS.acquire().await.map_err(|e| e.to_string())?;
    let p = p.to_path_buf();
    tauri::async_runtime::spawn_blocking(move || {
        if std::fs::metadata(&p).map_err(|e| e.to_string())?.len() > PICTURE_MAX {
            return Err("미리 보기에는 너무 큰 그림입니다".into());
        }
        render(std::fs::read(&p).map_err(|e| e.to_string())?, want)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn render(b: Vec<u8>, want: Size) -> R<String> {
    use image::{DynamicImage, ImageDecoder, ImageReader};
    // By content, not by name.
    let mime = match b.as_slice() {
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        // Photos of iPhones: only Apple's web views show them, the page notices.
        [_, _, _, _, b'f', b't', b'y', b'p', b'h', b'e', ..] | [_, _, _, _, b'f', b't', b'y', b'p', b'm', b'i', b'f', b'1', ..] => "image/heic",
        _ => return Err("그림 파일이 아닙니다".into()),
    };
    let as_is = |b: &[u8]| format!("data:{mime};base64,{}", B64.encode(b));
    // Scaling would stop an animation.
    let keep = match mime {
        "image/heic" => true,
        "image/gif" if want != Size::Tile => b.len() <= 8 << 20,
        _ => {
            b.len()
                <= match want {
                    Size::Full => 8 << 20,
                    Size::Thumb => 200 << 10,
                    Size::Tile => 40 << 10,
                }
        }
    };
    if keep {
        return Ok(as_is(&b));
    }
    let max = match want {
        Size::Full => 2560,
        Size::Thumb => 960,
        Size::Tile => 320,
    };
    let small = || -> image::ImageResult<Vec<u8>> {
        let mut d = ImageReader::new(std::io::Cursor::new(&b)).with_guessed_format()?.into_decoder()?;
        // How the camera was held.
        let turn = d.orientation()?;
        let mut i = DynamicImage::from_decoder(d)?;
        if i.width().max(i.height()) > max {
            i = i.thumbnail(max, max);
        }
        i.apply_orientation(turn);
        let mut out = std::io::Cursor::new(Vec::new());
        if i.color().has_alpha() {
            i.to_rgba8().write_to(&mut out, image::ImageFormat::Png)?;
        } else {
            i.to_rgb8().write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 84))?;
        }
        Ok(out.into_inner())
    };
    match small() {
        Ok(s) => Ok(format!("data:{};base64,{}", if s.starts_with(&[0xff]) { "image/jpeg" } else { "image/png" }, B64.encode(s))),
        // A kind of picture we cannot read but the web view may.
        Err(_) if b.len() <= 12 << 20 => Ok(as_is(&b)),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(id: &str, seq: i64, body: Value) -> Value {
        json!({ "id": id, "seq": seq, "rev": seq, "kind": "msg", "from": "acc", "from_device": "dev", "from_name": "kim",
                "files": [{ "size": 26 }], "ts": 5, "body": body })
    }

    #[test]
    fn messages_open_when_their_key_comes() {
        let st = Chat::default();
        let key: e2ee::Key = [3; 32];
        let (nonce, data) = e2ee::seal_json(&key, &aad("room", 2, "m1", "acc", "dev"), &json!({ "text": "hi", "names": ["a.txt"], "fk": "x" })).unwrap();
        let m = raw("m1", 4, json!({ "enc": ALG, "epoch": 2, "nonce": nonce, "data": data }));
        let locked = read_msg(&st, "c", "room", &m);
        assert!(locked.locked && locked.text.is_empty());
        st.keys.lock().unwrap().insert(("c".into(), "room".into(), 2), key);
        let open = read_msg(&st, "c", "room", &locked.raw);
        assert_eq!((open.text.as_str(), open.files[0]["name"].as_str(), open.files[0]["size"].as_u64()), ("hi", Some("a.txt"), Some(10)));
        // Said to be from someone else, it does not open.
        let mut forged = m.clone();
        forged["from"] = json!("other");
        assert!(read_msg(&st, "c", "room", &forged).locked);
        assert!(shown(&open).get("fk").is_none());
    }

    #[test]
    fn previews_open_with_their_message() {
        let st = Chat::default();
        let key: e2ee::Key = [3; 32];
        st.keys.lock().unwrap().insert(("c".into(), "room".into(), 2), key);
        let preview = json!({ "preview": { "url": "https://a.com/", "title": "A" } });
        let seal = |aad: &str, v: &Value| {
            let (nonce, data) = e2ee::seal_json(&key, aad, v).unwrap();
            json!({ "enc": ALG, "epoch": 2, "nonce": nonce, "data": data })
        };
        let mut m = raw("m1", 4, seal(&aad("room", 2, "m1", "acc", "dev"), &json!({ "text": "https://a.com", "names": ["v.mp4"], "posters": { "0": "data:image/jpeg;base64,AA==" } })));
        m["extra"] = seal(&extra_aad("room", 2, "m1", "acc", "dev"), &preview);
        let open = read_msg(&st, "c", "room", &m);
        assert_eq!((open.preview["title"].as_str(), open.files[0]["poster"].as_str()), (Some("A"), Some("data:image/jpeg;base64,AA==")));
        // Another message's does not.
        m["extra"] = seal(&extra_aad("room", 2, "m2", "acc", "dev"), &preview);
        assert!(read_msg(&st, "c", "room", &m).preview.is_null());
        let mut plain = raw("m3", 5, json!({ "enc": "none", "text": "x" }));
        plain["extra"] = json!({ "enc": "none", "preview": preview["preview"] });
        assert_eq!(read_msg(&st, "c", "room", &plain).preview["url"], "https://a.com/");
    }

    #[test]
    fn changes_find_their_place() {
        let st = Chat::default();
        let msg = |seq| read_msg(&st, "c", "r", &raw(&format!("m{seq}"), seq, json!({ "text": seq.to_string() })));
        let mut r = Room { more: true, ..Default::default() };
        for s in [5, 9, 7] {
            put(&mut r, msg(s));
        }
        assert_eq!(r.msgs.iter().map(|m| m.seq).collect::<Vec<_>>(), [5, 7, 9]);
        put(&mut r, msg(2));
        assert_eq!(r.msgs.len(), 3, "a page not loaded yet");
        put(&mut r, Msg { deleted: true, ..msg(7) });
        assert!(r.msgs[1].deleted && r.msgs.len() == 3);
        // Deleted here up to 7: only what came after is left, and nothing older returns.
        r.cleared = 7;
        r.forget_cleared();
        r.more = false;
        put(&mut r, msg(6));
        assert_eq!(r.msgs.iter().map(|m| m.seq).collect::<Vec<_>>(), [9]);
    }

    #[test]
    fn thumbnails() {
        let noise = image::RgbImage::from_fn(2000, 1000, |x, y| image::Rgb([(x * 7 + y * 13) as u8, (x * y) as u8, (x ^ y) as u8]));
        let mut jpg = std::io::Cursor::new(Vec::new());
        noise.write_to(&mut jpg, image::ImageFormat::Jpeg).unwrap();
        let mut jpg = jpg.into_inner();
        assert!(jpg.len() > 200 << 10);
        // Exif: turned by 90 degrees.
        let exif = b"\xff\xe1\x00\x22Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        jpg.splice(2..2, exif.iter().copied());
        let url = render(jpg, Size::Thumb).unwrap();
        let b = B64.decode(url.strip_prefix("data:image/jpeg;base64,").unwrap()).unwrap();
        let i = image::load_from_memory(&b).unwrap();
        assert_eq!((i.width(), i.height()), (480, 960));
        assert!(render(b"MZ not a picture".to_vec(), Size::Thumb).is_err());
        assert!(render(b"\0\0\0\x18ftypheic....".to_vec(), Size::Thumb).unwrap().starts_with("data:image/heic"));
    }
}
