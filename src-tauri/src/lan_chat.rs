//! Chats with people on the LAN who use no relay of ours. There is no account to tell who
//! they are, so each device is its own contact, and no server: both sides keep the
//! conversation (`lan-chat.json`), and messages arrive only while both are running.
//!
//! Same page as relay chats (ui/chat.js), as connection "lan" and room = the peer's id.
//! On the wire (docs/relay-protocol.md 13): `chat` like `msg`, and `chat_ctl` for read
//! marks, typing, deletions and the previews of links.

use crate::chat::Msg;
use crate::chat_host as host;
use crate::history;
use crate::net;
use crate::preview;
use crate::state::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

pub const LAN: &str = "lan";
/// First protocol version with LAN chats.
pub const SINCE: u32 = 4;
/// Messages kept per room.
const KEEP: usize = 3000;
/// Sent to the page when a room opens; older ones when scrolling up.
const PAGE: usize = 80;

type R<T> = Result<T, String>;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Line {
    msg: Msg,
    /// Where each attachment is on this computer.
    paths: Vec<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Room {
    /// The peer's device id.
    id: String,
    /// The peer's name when last heard of.
    name: String,
    /// What the user calls it.
    alias: String,
    muted: bool,
    created: i64,
    seq: i64,
    /// Read up to here, by the user and by the peer.
    read: i64,
    peer_read: i64,
    lines: Vec<Line>,
    /// How many of `lines` the page asked for.
    #[serde(skip)]
    shown: usize,
}

pub struct LanChat {
    rooms: Mutex<Vec<Room>>,
    saving: AtomicBool,
}

impl LanChat {
    pub fn load(dir: &Path) -> Self {
        let rooms = std::fs::read(dir.join("lan-chat.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self { rooms: Mutex::new(rooms), saving: AtomicBool::new(false) }
    }

    fn room<T>(&self, id: &str, f: impl FnOnce(&mut Room) -> T) -> Option<T> {
        self.rooms.lock().unwrap().iter_mut().find(|r| r.id == id).map(f)
    }

    /// Finds or starts the room of a peer.
    fn enter(&self, id: &str, name: &str) {
        let mut rooms = self.rooms.lock().unwrap();
        match rooms.iter_mut().find(|r| r.id == id) {
            Some(r) if !name.is_empty() => r.name = name.into(),
            Some(_) => {}
            None => rooms.push(Room { id: id.into(), name: name.into(), created: host::now(), ..Default::default() }),
        }
    }
}

fn state(app: &AppHandle) -> tauri::State<'_, LanChat> {
    app.state::<LanChat>()
}

fn changed(app: &AppHandle, room: &str) {
    if !state(app).saving.swap(true, Ordering::SeqCst) {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let st = state(&app);
            st.saving.store(false, Ordering::SeqCst);
            let b = serde_json::to_vec(&*st.rooms.lock().unwrap()).unwrap_or_default();
            let p = host::dir(&app).join("lan-chat.json");
            let tmp = p.with_extension("tmp");
            if std::fs::write(&tmp, b).is_ok() {
                let _ = std::fs::rename(&tmp, &p);
            }
        });
    }
    let _ = app.emit("chat", json!({ "conn": LAN, "room": room }));
    host::unread_changed(app);
}

fn files_dir(app: &AppHandle, id: &str) -> PathBuf {
    host::dir(app).join("lan-files").join(id)
}

fn valid_id(id: &str) -> bool {
    (8..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn unread_in(r: &Room) -> usize {
    r.lines.iter().rev().take_while(|l| l.msg.seq > r.read).filter(|l| l.msg.from != "me" && !l.msg.deleted).count()
}

pub fn has_unread(app: &AppHandle, room: &str) -> bool {
    state(app).rooms.lock().unwrap().iter().any(|r| r.id == room && unread_in(r) > 0)
}

pub fn unread(app: &AppHandle) -> i64 {
    state(app).rooms.lock().unwrap().iter().filter(|r| !r.muted).map(|r| unread_in(r) as i64).sum()
}

fn add(r: &mut Room, mut line: Line) {
    r.seq += 1;
    line.msg.seq = r.seq;
    line.msg.rev = r.seq;
    line.msg.kind = "msg".into();
    r.lines.push(line);
    r.shown += 1;
}

// ---------------------------------------------------------------- the peer

/// A peer to chat with, or why not.
fn peer(app: &AppHandle, id: &str) -> R<Peer> {
    let st = app.state::<AppState>();
    let p = st.data.lock().unwrap().peers.get(id).cloned().ok_or("알 수 없는 사용자입니다")?;
    if !p.online {
        return Err("상대가 오프라인입니다. LAN 채팅은 서로 켜져 있을 때만 보낼 수 있습니다".into());
    }
    if p.ver < SINCE {
        return Err("상대의 PopupMessenger가 채팅을 지원하지 않는 이전 버전입니다. 쪽지를 보내세요".into());
    }
    if st.relay.rules().iter().any(|(c, _, block)| *block && !p.routes.iter().any(|r| &r.conn == c)) {
        return Err("서버 정책상 릴레이 서버를 쓰지 않는 사용자에게는 보낼 수 없습니다".into());
    }
    Ok(p)
}

/// Read marks, typing, deletions and previews; lost ones do not matter much.
async fn control(app: &AppHandle, room: &str, mut v: Value) -> R<()> {
    let p = peer(app, room)?;
    v["t"] = json!("chat_ctl");
    v["from"] = json!(app.state::<AppState>().my_meta());
    let mut s = net::connect(&p).await?;
    net::write_frame(&mut s, &v).await?;
    net::read_frame(&mut s, Duration::from_secs(10)).await.map(|_| ())
}

/// `chat_ctl` from a peer.
pub fn on_control(app: &AppHandle, from: &Meta, v: &Value) {
    let st = state(app);
    let id = v["id"].as_str().unwrap_or("");
    match v["op"].as_str().unwrap_or("") {
        "typing" => {
            let _ = app.emit("chat-typing", json!({ "conn": LAN, "room": from.id, "account": from.id }));
        }
        "read" => {
            let moved = st.room(&from.id, |r| {
                let seq = r.lines.iter().rev().find(|l| l.msg.id == id).map(|l| l.msg.seq).unwrap_or(0);
                let moved = seq > r.peer_read;
                r.peer_read = r.peer_read.max(seq);
                moved
            });
            if moved == Some(true) {
                changed(app, &from.id);
            }
        }
        "preview" => {
            // Only for what they wrote.
            let p = preview::clean(&v["preview"]);
            let hit = st.room(&from.id, |r| r.lines.iter_mut().find(|l| l.msg.id == id && l.msg.from == from.id && !l.msg.deleted).map(|l| l.msg.preview = p).is_some());
            if hit == Some(true) {
                changed(app, &from.id);
            }
        }
        "delete" => {
            // Only their own.
            let hit = st.room(&from.id, |r| r.lines.iter_mut().find(|l| l.msg.id == id && l.msg.from == from.id).map(erase).is_some());
            if hit == Some(true) {
                let _ = std::fs::remove_dir_all(files_dir(app, id));
                changed(app, &from.id);
            }
        }
        _ => {}
    }
}

fn erase(l: &mut Line) {
    l.msg = Msg { deleted: true, text: String::new(), files: vec![], reply: Value::Null, preview: Value::Null, ..l.msg.clone() };
    l.paths.clear();
}

/// `chat` from a peer whose attachments (names and sizes already checked) follow.
/// Returns whether the message is here already.
pub fn known(app: &AppHandle, from: &str, id: &str) -> R<bool> {
    if !valid_id(id) {
        return Err("잘못된 메시지입니다".into());
    }
    Ok(state(app).room(from, |r| r.lines.iter().any(|l| l.msg.id == id)).unwrap_or(false))
}

/// Where attachment `idx` of a message being received goes.
pub fn incoming_dir(app: &AppHandle, id: &str, idx: usize) -> PathBuf {
    files_dir(app, id).join(idx.to_string())
}

pub fn receive(app: &AppHandle, from: &Meta, v: &Value, files: Vec<FileEntry>) {
    let st = state(app);
    let text = |v: &Value, max: usize| -> String { v.as_str().unwrap_or("").chars().take(max).collect() };
    let reply = &v["reply"];
    let msg = Msg {
        id: text(&v["id"], 64),
        from: from.id.clone(),
        from_name: from.name.clone(),
        ts: host::now(),
        text: v["text"].as_str().unwrap_or("").to_string(),
        files: described(files.iter().map(|f| (&f.name, f.size)), &v["posters"]),
        reply: if reply.is_object() { json!({ "id": text(&reply["id"], 64), "name": text(&reply["name"], 100), "text": text(&reply["text"], 300) }) } else { Value::Null },
        ..Default::default()
    };
    st.enter(&from.id, &from.name);
    let muted = st.room(&from.id, |r| {
        add(r, Line { msg: msg.clone(), paths: files.into_iter().map(|f| f.path).collect() });
        // They were looking at the room to write in it.
        r.peer_read = r.seq;
        trim(app, r);
        r.muted
    });
    changed(app, &from.id);
    if muted == Some(false) {
        host::incoming(app, LAN, &from.id, "", &msg);
    }
}

/// Attachments as the page knows them, videos with their stills.
fn described<'a>(files: impl Iterator<Item = (&'a String, u64)>, stills: &Value) -> Vec<Value> {
    let files: Vec<_> = files.collect();
    let stills = crate::chat::posters(stills, files.len()).unwrap_or_default();
    files
        .iter()
        .enumerate()
        .map(|(i, (name, size))| {
            let mut v = json!({ "name": name, "size": size });
            if let Some(p) = stills[i.to_string()].as_str() {
                v["poster"] = json!(p);
            }
            v
        })
        .collect()
}

fn trim(app: &AppHandle, r: &mut Room) {
    if r.lines.len() > KEEP {
        for l in r.lines.drain(..r.lines.len() - KEEP) {
            if !l.paths.is_empty() && l.msg.from != "me" {
                let _ = std::fs::remove_dir_all(files_dir(app, &l.msg.id));
            }
        }
    }
}

// ---------------------------------------------------------------- commands
// Named and answered like those of chat.rs; the page puts "lan_" in front.

#[tauri::command]
pub fn lan_chat_rooms(app: AppHandle) -> Vec<Value> {
    let st = app.state::<AppState>();
    let me = st.settings.lock().unwrap().name.clone();
    let shown = st.peers(false);
    let rooms = state(&app).rooms.lock().unwrap().clone();
    rooms
        .iter()
        .map(|r| {
            let name = shown.iter().find(|p| p.id == r.id).map(|p| p.display.clone()).unwrap_or_else(|| r.name.clone());
            let last = r.lines.last();
            json!({
                "conn": LAN, "id": r.id, "kind": "direct", "name": r.alias, "me": "me", "muted": r.muted,
                "members": [{ "account": "me", "name": me, "username": "", "read": r.read }, { "account": r.id, "name": name, "username": "", "read": r.peer_read }],
                "rev": r.seq, "read": r.read, "unread": unread_in(r), "last": last.map(|l| json!(l.msg)),
                "ts": last.map(|l| l.msg.ts).unwrap_or(r.created), "created": r.created, "created_by": "me", "hidden": false,
            })
        })
        .collect()
}

fn page(app: &AppHandle, room: &str) -> R<Value> {
    state(app)
        .room(room, |r| {
            r.shown = r.shown.clamp(PAGE, KEEP);
            let from = r.lines.len().saturating_sub(r.shown);
            json!({ "msgs": r.lines[from..].iter().map(|l| json!(l.msg)).collect::<Vec<_>>(), "more": from > 0, "loaded": true })
        })
        .ok_or_else(|| "없는 채팅방입니다".into())
}

#[tauri::command]
pub fn lan_chat_open(app: AppHandle, room: String) -> R<Value> {
    page(&app, &room)
}

#[tauri::command]
pub fn lan_chat_messages(app: AppHandle, room: String) -> R<Value> {
    page(&app, &room)
}

#[tauri::command]
pub fn lan_chat_older(app: AppHandle, room: String) -> R<Value> {
    state(&app).room(&room, |r| r.shown = r.shown.max(PAGE) + PAGE);
    page(&app, &room)
}

#[tauri::command]
pub fn lan_chat_create(app: AppHandle, members: Vec<String>) -> R<String> {
    let id = members.first().cloned().ok_or("대화할 사람을 고르세요")?;
    let name = app.state::<AppState>().data.lock().unwrap().peers.get(&id).map(|p| (p.name.clone(), p.ver));
    let (name, ver) = name.ok_or("알 수 없는 사용자입니다")?;
    if ver < SINCE && state(&app).room(&id, |_| ()).is_none() {
        return Err("상대의 PopupMessenger가 채팅을 지원하지 않는 이전 버전입니다. 쪽지를 보내세요".into());
    }
    state(&app).enter(&id, &name);
    changed(&app, &id);
    Ok(id)
}

#[derive(Deserialize)]
pub struct Outgoing {
    room: String,
    id: String,
    text: String,
    files: Vec<String>,
    #[serde(default)]
    reply: Value,
    #[serde(default)]
    posters: Value,
}

#[tauri::command]
pub async fn lan_chat_send(app: AppHandle, msg: Outgoing) -> R<()> {
    if msg.text.trim().is_empty() && msg.files.is_empty() {
        return Err("내용을 입력하세요".into());
    }
    if !valid_id(&msg.id) {
        return Err("잘못된 메시지입니다".into());
    }
    let p = peer(&app, &msg.room)?;
    let _busy = host::busy();
    let g = net::gather(&app, &msg.id, &msg.files).await?;
    let files: Vec<Value> = g.list.iter().map(|f| json!({ "name": f.1, "size": f.2 })).collect();
    let mut hdr = json!({ "t": "chat", "id": msg.id, "text": msg.text, "reply": msg.reply, "files": files });
    if let Some(p) = crate::chat::posters(&msg.posters, files.len()) {
        hdr["posters"] = p;
    }
    let files = described(g.list.iter().map(|f| (&f.1, f.2)), &msg.posters);
    let total: u64 = g.list.iter().map(|f| f.2).sum();
    let mut last = Instant::now();
    let r = net::stream(&app, &p, hdr, &g.list, |done| {
        if last.elapsed() > Duration::from_millis(150) {
            last = Instant::now();
            let _ = app.emit("chat-progress", json!({ "id": msg.id, "done": done, "total": total }));
        }
    })
    .await;
    let _ = std::fs::remove_dir_all(&g.tmp);
    r.map_err(|e| e.1)?;
    let me = app.state::<AppState>().settings.lock().unwrap().name.clone();
    state(&app).room(&msg.room, |r| {
        if r.lines.iter().any(|l| l.msg.id == msg.id) {
            return;
        }
        let m = Msg { id: msg.id.clone(), from: "me".into(), from_name: me, ts: host::now(), text: msg.text.clone(), files, reply: msg.reply.clone(), ..Default::default() };
        add(r, Line { msg: m, paths: g.sources.clone() });
        r.read = r.seq;
        trim(&app, r);
    });
    changed(&app, &msg.room);
    if let Some(url) = preview::links(&msg.text).into_iter().next().filter(|_| host::link_previews(&app)) {
        tauri::async_runtime::spawn(async move {
            let Some(p) = preview::get(&url).await else { return };
            state(&app).room(&msg.room, |r| r.lines.iter_mut().find(|l| l.msg.id == msg.id && !l.msg.deleted).map(|l| l.msg.preview = p.clone()));
            changed(&app, &msg.room);
            let _ = control(&app, &msg.room, json!({ "op": "preview", "id": msg.id, "preview": p })).await;
        });
    }
    Ok(())
}

#[tauri::command]
pub async fn lan_chat_read(app: AppHandle, room: String, seq: i64) -> R<()> {
    let last = state(&app)
        .room(&room, |r| {
            if seq <= r.read {
                return None;
            }
            r.read = seq.min(r.seq);
            r.lines.iter().rev().find(|l| l.msg.seq <= seq && l.msg.from != "me").map(|l| l.msg.id.clone())
        })
        .flatten();
    changed(&app, &room);
    if let Some(id) = last {
        let _ = control(&app, &room, json!({ "op": "read", "id": id })).await;
    }
    Ok(())
}

#[tauri::command]
pub async fn lan_chat_typing(app: AppHandle, room: String) -> R<()> {
    control(&app, &room, json!({ "op": "typing" })).await
}

/// Takes one's own message back; the peer must be there to do the same.
#[tauri::command]
pub async fn lan_chat_delete(app: AppHandle, room: String, id: String) -> R<()> {
    control(&app, &room, json!({ "op": "delete", "id": id })).await?;
    state(&app).room(&room, |r| r.lines.iter_mut().find(|l| l.msg.id == id && l.msg.from == "me").map(erase));
    changed(&app, &room);
    Ok(())
}

#[tauri::command]
pub fn lan_chat_mute(app: AppHandle, room: String, on: bool) {
    state(&app).room(&room, |r| r.muted = on);
    changed(&app, &room);
}

#[tauri::command]
pub fn lan_chat_alias(app: AppHandle, room: String, name: String) {
    state(&app).room(&room, |r| r.alias = name.trim().chars().take(80).collect());
    changed(&app, &room);
}

/// Deletes the conversation on this computer.
#[tauri::command]
pub fn lan_chat_clear(app: AppHandle, room: String) {
    let gone = {
        let st = state(&app);
        let mut rooms = st.rooms.lock().unwrap();
        rooms.iter().position(|r| r.id == room).map(|i| rooms.remove(i))
    };
    for l in gone.iter().flat_map(|r| &r.lines).filter(|l| !l.paths.is_empty()) {
        let _ = std::fs::remove_dir_all(files_dir(&app, &l.msg.id));
    }
    changed(&app, &room);
}

fn path_of(app: &AppHandle, room: &str, id: &str, idx: usize) -> R<PathBuf> {
    let p = state(app).room(room, |r| r.lines.iter().find(|l| l.msg.id == id).and_then(|l| l.paths.get(idx).cloned())).flatten();
    p.map(PathBuf::from).filter(|p| p.is_file()).ok_or_else(|| "파일이 없습니다. 옮기거나 지웠을 수 있습니다".into())
}

#[tauri::command]
pub async fn lan_chat_file(app: AppHandle, room: String, id: String, idx: usize, action: String) -> R<String> {
    host::use_file(&app, &path_of(&app, &room, &id, idx)?, &action).await
}

#[tauri::command]
pub async fn lan_chat_picture(app: AppHandle, room: String, id: String, idx: usize, thumb: Option<bool>, tile: Option<bool>) -> R<String> {
    crate::chat::picture(&path_of(&app, &room, &id, idx)?, crate::chat::Size::of(thumb, tile)).await
}

// Everything is here already: looked through as it is, without history.rs.

/// `room` empty: all rooms.
#[tauri::command]
pub async fn lan_chat_search(app: AppHandle, room: String, q: String, before: Option<i64>) -> Vec<Value> {
    let words = history::words(&q);
    let before = before.unwrap_or(i64::MAX);
    let st = state(&app);
    let rooms = st.rooms.lock().unwrap();
    let mut out: Vec<Value> = rooms
        .iter()
        .filter(|r| !words.is_empty() && (room.is_empty() || r.id == room))
        .flat_map(|r| r.lines.iter().rev().filter(|l| l.msg.ts < before).map(move |l| (r, l)))
        .filter(|(_, l)| {
            let hay = history::hay(&l.msg);
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .map(|(r, l)| history::hit(LAN, &r.id, &l.msg))
        .collect();
    out.sort_by_key(|v| -v["ts"].as_i64().unwrap_or(0));
    out.truncate(60);
    out
}

#[tauri::command]
pub async fn lan_chat_around(app: AppHandle, room: String, id: Option<String>, seq: Option<i64>, before: usize, after: usize) -> R<Value> {
    state(&app)
        .room(&room, |r| {
            let seq = match id {
                Some(id) => r.lines.iter().find(|l| l.msg.id == id).map(|l| l.msg.seq).ok_or("메시지가 없습니다")?,
                None => seq.unwrap_or(i64::MAX),
            };
            let mid = r.lines.partition_point(|l| l.msg.seq <= seq);
            let (from, to) = (mid.saturating_sub(before), mid.saturating_add(after).min(r.lines.len()));
            let msgs: Vec<Value> = r.lines[from..to].iter().map(|l| json!(l.msg)).collect();
            Ok(json!({ "seq": seq, "msgs": msgs, "older": from > 0, "newer": to < r.lines.len() }))
        })
        .ok_or("없는 채팅방입니다")?
}

#[tauri::command]
pub async fn lan_chat_media(app: AppHandle, room: String, kind: String, before: Option<i64>) -> Value {
    const N: usize = 60;
    let before = before.unwrap_or(i64::MAX);
    let mut msgs: Vec<Value> = state(&app)
        .room(&room, |r| r.lines.iter().rev().filter(|l| l.msg.seq < before && history::shares(&l.msg, &kind)).take(N + 1).map(|l| json!(l.msg)).collect())
        .unwrap_or_default();
    let more = msgs.len() > N;
    msgs.truncate(N);
    json!({ "msgs": msgs, "more": more, "all": true })
}

#[tauri::command]
pub async fn lan_chat_save_all(app: AppHandle, room: String, id: String, idxs: Vec<usize>) -> R<String> {
    let paths = idxs.iter().map(|i| path_of(&app, &room, &id, *i)).collect::<R<Vec<_>>>()?;
    host::save_files(&app, &paths).await
}
