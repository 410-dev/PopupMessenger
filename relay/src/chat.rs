//! Chat rooms (protocol 11). Unlike notes, which are stored only until every device
//! fetched them, chat messages stay on the server for the policy's retention, and every
//! member reads the room's whole history.
//!
//! In an end-to-end encrypted tenancy the bodies and room names are ciphertext under a
//! room key. A room has numbered keys (epochs); each device gets every epoch's key
//! wrapped for it by a device that already has it, which is how new devices and invited
//! people can read what was said before. When someone leaves (or a device is removed)
//! `rooms.rekey` is set and nothing can be sent until a member makes the next epoch.
//! Triggers in the schema (store.rs) keep `room_keys` and `rekey` right however a
//! device or account goes away.

use crate::relay::{perr, receive_files, Io, PErr};
use crate::settings::{Contacts, Encryption};
use crate::store::{self, now_ms};
use crate::tenant::Tenant;
use crate::{frame, push, relay};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::timeout;

/// People in one room.
pub const MAX_MEMBERS: usize = 200;
/// A page of history stops after this many bytes of bodies (frames are at most 8 MiB).
const PAGE_BYTES: usize = 3 * 1024 * 1024;
/// Longer bodies are left out of the room list's "last message".
const LAST_BYTES: usize = 8 * 1024;
/// What may be added to a message later.
const EXTRA_BYTES: usize = 256 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(60);
const DAY: i64 = 86_400_000;

type R<T> = Result<T, PErr>;

fn db_err(e: rusqlite::Error) -> PErr {
    perr("bad_request", e.to_string())
}

fn str_of<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}

fn valid_id(id: &str) -> bool {
    (8..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

pub fn blob_dir(dir: &Path, id: &str) -> PathBuf {
    dir.join("chat").join(id)
}

// ---------------------------------------------------------------- requests

/// Handles a chat request on a control connection; `None` if `t` is not one.
pub fn request(tn: &Tenant, me: &str, device: &str, t: &str, req: &Value) -> Option<R<Value>> {
    const ALL: [&str; 17] = [
        "rooms", "room_create", "room_invite", "room_leave", "room_rename", "room_mute", "room_alias", "room_clear", "chat_history", "chat_send",
        "chat_read", "chat_typing", "chat_delete", "chat_keys", "chat_missing", "chat_key_put", "chat_extra",
    ];
    if t != "chat_key_drop" && !ALL.contains(&t) {
        return None;
    }
    if !tn.settings().policy.chat.enabled {
        return Some(Err(perr("policy", "이 Tenancy는 채팅을 쓰지 않습니다")));
    }
    Some(match t {
        "rooms" => rooms(tn, me, device),
        "room_create" => create(tn, me, req),
        "room_invite" => invite(tn, me, req),
        "room_leave" => leave(tn, me, req),
        "room_rename" => rename(tn, me, req),
        "room_mute" => mute(tn, me, req),
        "room_alias" => alias(tn, me, req),
        "room_clear" => clear(tn, me, req),
        "chat_history" => history(tn, me, req),
        "chat_send" => send(tn, me, device, req),
        "chat_read" => read(tn, me, req),
        "chat_typing" => typing(tn, me, device, req),
        "chat_delete" => delete(tn, me, req),
        "chat_extra" => extra(tn, me, device, req),
        "chat_keys" => keys(tn, me, device, req),
        "chat_missing" => missing(tn, me, device),
        "chat_key_put" => key_put(tn, me, device, req),
        _ => key_drop(tn, device, req),
    })
}

fn is_member(c: &Connection, room: &str, account: &str) -> bool {
    c.query_row("SELECT 1 FROM room_members WHERE room = ?1 AND account = ?2", [room, account], |_| Ok(())).is_ok()
}

fn need_member(c: &Connection, room: &str, account: &str) -> R<()> {
    if is_member(c, room, account) {
        Ok(())
    } else {
        Err(perr("not_found", "참여하고 있는 채팅방이 아닙니다"))
    }
}

fn member_ids(c: &Connection, room: &str) -> Vec<String> {
    c.prepare_cached("SELECT account FROM room_members WHERE room = ?1 ORDER BY joined, account")
        .and_then(|mut st| st.query_map([room], |r| r.get(0))?.collect())
        .unwrap_or_default()
}

fn name_of(c: &Connection, account: &str) -> String {
    store::display_name(c, account)
}

const MSG_COLS: &str = "id, seq, rev, kind, from_account, from_device, from_name, body, files, files_gone, created, deleted, extra";

fn msg_row(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    let body: String = r.get(7)?;
    let files: String = r.get(8)?;
    let gone: bool = r.get(9)?;
    let extra: String = r.get(12)?;
    let mut m = json!({
        "id": r.get::<_, String>(0)?, "seq": r.get::<_, i64>(1)?, "rev": r.get::<_, i64>(2)?, "kind": r.get::<_, String>(3)?,
        "from": r.get::<_, String>(4)?, "from_device": r.get::<_, String>(5)?, "from_name": r.get::<_, String>(6)?,
        "body": serde_json::from_str::<Value>(&body).unwrap_or(json!({})),
        "files": relay::files_json(&files), "files_expired": gone,
        "ts": r.get::<_, i64>(10)?, "deleted": r.get::<_, bool>(11)?,
    });
    if !extra.is_empty() {
        m["extra"] = serde_json::from_str(&extra).unwrap_or_default();
    }
    Ok(m)
}

fn message(c: &Connection, id: &str) -> Option<Value> {
    c.query_row(&format!("SELECT {MSG_COLS} FROM chat WHERE id = ?1"), [id], msg_row).optional().ok().flatten()
}

/// A room as `viewer` sees it.
fn view(c: &Connection, room: &str, viewer: &str) -> Option<Value> {
    let (kind, name, rev, epoch, rekey, created, by): (String, String, i64, i64, bool, i64, String) = c
        .query_row("SELECT kind, name, rev, epoch, rekey, created, created_by FROM rooms WHERE id = ?1", [room], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))
        })
        .ok()?;
    let (read, muted, cleared, alias): (i64, bool, i64, String) = c
        .query_row("SELECT read, muted, cleared, alias FROM room_members WHERE room = ?1 AND account = ?2", [room, viewer], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .ok()?;
    let members: Vec<Value> = c
        .prepare_cached(
            "SELECT m.account, a.username, m.read FROM room_members m JOIN accounts a ON a.id = m.account
             WHERE m.room = ?1 ORDER BY m.joined, m.account",
        )
        .and_then(|mut st| {
            st.query_map([room], |r| {
                let account: String = r.get(0)?;
                let name = name_of(c, &account);
                Ok(json!({ "account": account, "username": r.get::<_, Option<String>>(1)?, "name": name, "read": r.get::<_, i64>(2)? }))
            })?
            .collect()
        })
        .unwrap_or_default();
    let unread: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM chat WHERE room = ?1 AND seq > ?2 AND kind = 'msg' AND deleted = 0 AND from_account != ?3",
            params![room, read, viewer],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let mut last = c
        .query_row(&format!("SELECT {MSG_COLS} FROM chat WHERE room = ?1 AND seq > ?2 ORDER BY seq DESC LIMIT 1"), params![room, cleared], msg_row)
        .optional()
        .ok()
        .flatten()
        .unwrap_or(Value::Null);
    if let Some(l) = last.as_object_mut() {
        l.remove("extra");
    }
    if last["body"].to_string().len() > LAST_BYTES {
        last["body"] = json!({});
        last["long"] = json!(true);
    }
    Some(json!({
        "id": room, "kind": kind, "name": serde_json::from_str::<Value>(&name).unwrap_or(json!("")),
        "alias": serde_json::from_str::<Value>(&alias).unwrap_or(json!("")), "cleared": cleared, "members": members,
        "rev": rev, "read": read, "unread": unread, "muted": muted, "epoch": epoch, "rekey": rekey, "last": last,
        "created": created, "created_by": by,
    }))
}

/// Sends `v` to every connected device of the room's members but `except`.
fn tell(tn: &Tenant, members: &[String], v: &Value, except: &str) {
    for (d, a) in tn.hub.targets() {
        if d != except && members.contains(&a) {
            tn.hub.send(&d, v.clone());
        }
    }
}

/// Tells every member's devices about a changed room; each gets its own view.
fn room_changed(tn: &Tenant, room: &str) {
    let targets = tn.hub.targets();
    let out: Vec<(String, Value)> = {
        let c = tn.db();
        let ids = member_ids(&c, room);
        ids.iter()
            .filter(|a| targets.iter().any(|t| t.1 == **a))
            .filter_map(|a| Some((a.clone(), view(&c, room, a)?)))
            .collect()
    };
    for (d, a) in targets {
        if let Some((_, v)) = out.iter().find(|o| o.0 == a) {
            tn.hub.send(&d, json!({ "t": "event", "e": "room", "room": v }));
        }
    }
}

fn next_rev(c: &Connection, room: &str) -> R<i64> {
    c.query_row("UPDATE rooms SET rev = rev + 1 WHERE id = ?1 RETURNING rev", [room], |r| r.get(0)).map_err(db_err)
}

/// A line like "kim invited lee" in the history. Names are what the server knows anyway.
fn sys(c: &Connection, room: &str, by: &str, what: &str, names: &[String]) -> R<()> {
    let rev = next_rev(c, room)?;
    let body = json!({ "enc": "none", "sys": what, "names": names });
    c.execute(
        "INSERT INTO chat (id, room, seq, rev, kind, from_account, from_device, from_name, body, files, bytes, created)
         VALUES (?1, ?2, ?3, ?3, 'sys', ?4, '', ?5, ?6, '[]', 0, ?7)",
        params![store::new_id(), room, rev, by, name_of(c, by), body.to_string(), now_ms()],
    )
    .map_err(db_err)?;
    Ok(())
}

fn rooms(tn: &Tenant, me: &str, device: &str) -> R<Value> {
    let (list, wants) = {
        let c = tn.db();
        let ids: Vec<String> = c
            .prepare_cached("SELECT room FROM room_members WHERE account = ?1")
            .and_then(|mut st| st.query_map([me], |r| r.get(0))?.collect())
            .map_err(db_err)?;
        let list: Vec<Value> = ids.iter().filter_map(|r| view(&c, r, me)).collect();
        // Rooms with a key this device does not have: ask those who might.
        let wants: Vec<String> = c
            .prepare_cached(
                "SELECT r.id FROM rooms r JOIN room_members m ON m.room = r.id JOIN devices d ON d.id = ?2 AND d.pubkey != ''
                 WHERE m.account = ?1 AND r.epoch > (SELECT COUNT(*) FROM room_keys k WHERE k.room = r.id AND k.device = ?2)",
            )
            .and_then(|mut st| st.query_map([me, device], |r| r.get(0))?.collect())
            .unwrap_or_default();
        let mut people: Vec<String> = wants.iter().flat_map(|r| member_ids(&c, r)).collect();
        people.sort();
        people.dedup();
        (list, people)
    };
    if !wants.is_empty() {
        tell(tn, &wants, &json!({ "t": "event", "e": "chat_want" }), device);
    }
    Ok(json!({ "t": "rooms", "list": list }))
}

/// Accounts named in a request that `me` may start talking to.
fn people(tn: &Tenant, c: &Connection, me: &str, req: &Value) -> R<Vec<String>> {
    let scope = tn.settings().policy.contacts;
    let mut out: Vec<String> = Vec::new();
    for a in req["members"].as_array().into_iter().flatten().filter_map(|v| v.as_str()) {
        if out.iter().any(|x| x == a) {
            continue;
        }
        let active = c
            .query_row("SELECT state = 'active' FROM accounts WHERE id = ?1", [a], |r| r.get::<_, bool>(0))
            .unwrap_or(false);
        if !active || !store::can_see(c, scope, me, a) {
            return Err(perr("unknown_user", "이 서버에 없는 사용자가 있습니다"));
        }
        out.push(a.to_string());
        if out.len() > MAX_MEMBERS {
            break;
        }
    }
    Ok(out)
}

/// People in a room see each other (and each other's keys) on "lookup" servers too.
fn link_all(tn: &Tenant, accounts: &[String]) {
    if tn.settings().policy.contacts != Contacts::Lookup {
        return;
    }
    let mut changed = HashSet::new();
    {
        let mut db = tn.db();
        let Ok(tx) = db.transaction() else { return };
        for (i, a) in accounts.iter().enumerate() {
            for b in &accounts[i + 1..] {
                if store::link(&tx, a, b) {
                    changed.insert(a.clone());
                    changed.insert(b.clone());
                }
            }
        }
        let _ = tx.commit();
    }
    for a in changed {
        tn.contact_changed(&a);
    }
}

/// A room name: text, or ciphertext ({enc, epoch, nonce, data}) in an E2EE tenancy.
fn room_name(tn: &Tenant, v: &Value) -> R<String> {
    let e2ee = tn.settings().policy.encryption == Encryption::E2ee;
    match v {
        Value::Null => Ok("\"\"".into()),
        Value::String(s) if s.trim().is_empty() => Ok("\"\"".into()),
        Value::String(_) if e2ee => Err(perr("policy", "이 서버는 종단간 암호화된 방 이름만 받습니다")),
        Value::String(s) => Ok(json!(s.trim().chars().take(80).collect::<String>()).to_string()),
        Value::Object(_) if v.to_string().len() <= 2048 => Ok(v.to_string()),
        _ => Err(perr("bad_request", "방 이름이 올바르지 않습니다")),
    }
}

fn create(tn: &Tenant, me: &str, req: &Value) -> R<Value> {
    let direct = req["kind"] == "direct";
    let name = if direct { "\"\"".to_string() } else { room_name(tn, &req["name"])? };
    let (id, all, new) = {
        let mut db = tn.db();
        let mut others = people(tn, &db, me, req)?;
        others.retain(|a| a != me);
        // A direct room with nobody else is a place for notes to oneself.
        if direct && others.len() > 1 || !direct && others.is_empty() {
            return Err(perr("bad_request", "대화할 사람을 고르세요"));
        }
        if others.len() + 1 > MAX_MEMBERS {
            return Err(perr("policy", format!("채팅방에는 {MAX_MEMBERS}명까지 참여할 수 있습니다")));
        }
        let pair = direct.then(|| {
            let mut p = [me, others.first().map(String::as_str).unwrap_or(me)];
            p.sort();
            p.join("|")
        });
        let known: Option<String> = pair
            .as_ref()
            .and_then(|p| db.query_row("SELECT id FROM rooms WHERE pair = ?1", [p], |r| r.get(0)).optional().ok().flatten());
        let mut all = vec![me.to_string()];
        all.extend(others.iter().cloned());
        let tx = db.transaction().map_err(db_err)?;
        let new = known.is_none();
        let id = known.unwrap_or_else(store::new_id);
        if new {
            tx.execute(
                "INSERT INTO rooms (id, kind, pair, name, created, created_by) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, if direct { "direct" } else { "group" }, pair, name, now_ms(), me],
            )
            .map_err(db_err)?;
        }
        for a in &all {
            tx.execute("INSERT OR IGNORE INTO room_members (room, account, joined) VALUES (?1, ?2, ?3)", params![id, a, now_ms()])
                .map_err(db_err)?;
        }
        if new && !direct {
            let names: Vec<String> = others.iter().map(|a| name_of(&tx, a)).collect();
            sys(&tx, &id, me, "create", &names)?;
        }
        tx.commit().map_err(db_err)?;
        (id, all, new)
    };
    link_all(tn, &all);
    if new {
        room_changed(tn, &id);
    }
    let v = view(&tn.db(), &id, me);
    Ok(json!({ "t": "room", "room": v }))
}

fn need_group(c: &Connection, room: &str) -> R<()> {
    let kind: String = c.query_row("SELECT kind FROM rooms WHERE id = ?1", [room], |r| r.get(0)).unwrap_or_default();
    if kind == "group" {
        Ok(())
    } else {
        Err(perr("bad_request", "그룹 채팅방에서만 할 수 있습니다"))
    }
}

fn invite(tn: &Tenant, me: &str, req: &Value) -> R<Value> {
    let room = str_of(req, "room");
    let all = {
        let mut db = tn.db();
        need_member(&db, room, me)?;
        need_group(&db, room)?;
        let have = member_ids(&db, room);
        let mut add = people(tn, &db, me, req)?;
        add.retain(|a| !have.contains(a));
        if have.len() + add.len() > MAX_MEMBERS {
            return Err(perr("policy", format!("채팅방에는 {MAX_MEMBERS}명까지 참여할 수 있습니다")));
        }
        if !add.is_empty() {
            let tx = db.transaction().map_err(db_err)?;
            let names: Vec<String> = add.iter().map(|a| name_of(&tx, a)).collect();
            sys(&tx, room, me, "invite", &names)?;
            for a in &add {
                // What was said before is readable but does not count as unread.
                tx.execute(
                    "INSERT INTO room_members (room, account, joined, read) SELECT id, ?2, ?3, rev FROM rooms WHERE id = ?1",
                    params![room, a, now_ms()],
                )
                .map_err(db_err)?;
            }
            tx.commit().map_err(db_err)?;
        }
        have.into_iter().chain(add).collect::<Vec<_>>()
    };
    link_all(tn, &all);
    room_changed(tn, room);
    let v = view(&tn.db(), room, me);
    Ok(json!({ "t": "room", "room": v }))
}

fn leave(tn: &Tenant, me: &str, req: &Value) -> R<Value> {
    let room = str_of(req, "room");
    let empty = {
        let mut db = tn.db();
        need_member(&db, room, me)?;
        need_group(&db, room)?;
        let tx = db.transaction().map_err(db_err)?;
        sys(&tx, room, me, "leave", &[])?;
        tx.execute("DELETE FROM room_members WHERE room = ?1 AND account = ?2", [room, me]).map_err(db_err)?;
        // Their devices lose the keys; the schema's trigger has the others make a new one.
        tx.execute("DELETE FROM room_keys WHERE room = ?1 AND device IN (SELECT id FROM devices WHERE account = ?2)", [room, me])
            .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        member_ids(&db, room).is_empty()
    };
    if empty {
        drop_empty_rooms(tn);
    }
    tell(tn, &[me.to_string()], &json!({ "t": "event", "e": "room_gone", "room": room }), "");
    room_changed(tn, room);
    Ok(json!({ "t": "ok" }))
}

fn rename(tn: &Tenant, me: &str, req: &Value) -> R<Value> {
    let room = str_of(req, "room");
    let name = room_name(tn, &req["name"])?;
    {
        let mut db = tn.db();
        need_member(&db, room, me)?;
        need_group(&db, room)?;
        let tx = db.transaction().map_err(db_err)?;
        tx.execute("UPDATE rooms SET name = ?1 WHERE id = ?2", [&name, room]).map_err(db_err)?;
        // Re-encrypting the name under a new key (`quiet`) is not a rename.
        if req["quiet"] != true {
            sys(&tx, room, me, "rename", &[])?;
        }
        tx.commit().map_err(db_err)?;
    }
    room_changed(tn, room);
    Ok(json!({ "t": "ok" }))
}

fn mute(tn: &Tenant, me: &str, req: &Value) -> R<Value> {
    let room = str_of(req, "room");
    let v = {
        let c = tn.db();
        need_member(&c, room, me)?;
        c.execute("UPDATE room_members SET muted = ?1 WHERE room = ?2 AND account = ?3", params![req["on"] == true, room, me])
            .map_err(db_err)?;
        view(&c, room, me)
    };
    tell(tn, &[me.to_string()], &json!({ "t": "event", "e": "room", "room": v }), "");
    Ok(json!({ "t": "ok" }))
}

/// What only this account calls the room (its devices all do).
fn alias(tn: &Tenant, me: &str, req: &Value) -> R<Value> {
    let room = str_of(req, "room");
    let name = room_name(tn, &req["name"])?;
    let v = {
        let c = tn.db();
        need_member(&c, room, me)?;
        c.execute("UPDATE room_members SET alias = ?1 WHERE room = ?2 AND account = ?3", [&name, room, me]).map_err(db_err)?;
        view(&c, room, me)
    };
    tell(tn, &[me.to_string()], &json!({ "t": "event", "e": "room", "room": v }), "");
    Ok(json!({ "t": "ok" }))
}

/// Deletes the conversation so far for this account, on all its devices; the others keep
/// it. The account stays a member, so the room comes back with the next message.
fn clear(tn: &Tenant, me: &str, req: &Value) -> R<Value> {
    let room = str_of(req, "room");
    let (members, upto) = {
        let c = tn.db();
        need_member(&c, room, me)?;
        c.execute(
            "UPDATE room_members SET cleared = (SELECT rev FROM rooms WHERE id = ?1), read = (SELECT rev FROM rooms WHERE id = ?1) WHERE room = ?1 AND account = ?2",
            [room, me],
        )
        .map_err(db_err)?;
        let upto: i64 = c
            .query_row("SELECT cleared FROM room_members WHERE room = ?1 AND account = ?2", [room, me], |r| r.get(0))
            .map_err(db_err)?;
        drop_cleared(tn, &c, room);
        (member_ids(&c, room), upto)
    };
    tell(tn, &[me.to_string()], &json!({ "t": "event", "e": "room_cleared", "room": room, "upto": upto }), "");
    tell(tn, &members, &json!({ "t": "event", "e": "chat_read", "room": room, "account": me, "read": upto }), "");
    Ok(json!({ "t": "ok" }))
}

/// Messages that every member deleted are not kept for anyone.
fn drop_cleared(tn: &Tenant, c: &Connection, room: &str) {
    let gone: Vec<String> = c
        .prepare_cached("SELECT id FROM chat WHERE room = ?1 AND seq <= (SELECT MIN(cleared) FROM room_members WHERE room = ?1)")
        .and_then(|mut st| st.query_map([room], |r| r.get(0))?.collect())
        .unwrap_or_default();
    for id in gone {
        let _ = std::fs::remove_dir_all(blob_dir(&tn.dir, &id));
        let _ = c.execute("DELETE FROM chat WHERE id = ?1", [id]);
    }
}

/// `before`: the page of messages before that seq (newest page without it).
/// `since`: everything that changed after that rev (new and deleted messages).
fn history(tn: &Tenant, me: &str, req: &Value) -> R<Value> {
    let room = str_of(req, "room");
    let limit = req["limit"].as_i64().unwrap_or(50).clamp(1, 200);
    let c = tn.db();
    need_member(&c, room, me)?;
    let cleared: i64 = c
        .query_row("SELECT cleared FROM room_members WHERE room = ?1 AND account = ?2", [room, me], |r| r.get(0))
        .map_err(db_err)?;
    let since = req["since"].as_i64();
    let (sql, key) = match since {
        Some(s) => (format!("SELECT {MSG_COLS} FROM chat WHERE room = ?1 AND rev > ?2 AND seq > ?4 ORDER BY rev LIMIT ?3"), s),
        None => (
            format!("SELECT {MSG_COLS} FROM chat WHERE room = ?1 AND seq < ?2 AND seq > ?4 ORDER BY seq DESC LIMIT ?3"),
            req["before"].as_i64().unwrap_or(i64::MAX),
        ),
    };
    let mut st = c.prepare_cached(&sql).map_err(db_err)?;
    let rows = st.query_map(params![room, key, limit + 1, cleared], msg_row).map_err(db_err)?;
    let mut list: Vec<Value> = Vec::new();
    let (mut more, mut bytes) = (false, 0);
    for m in rows.filter_map(Result::ok) {
        bytes += m["body"].to_string().len() + m.get("extra").map_or(0, |e| e.to_string().len());
        if list.len() as i64 == limit || (!list.is_empty() && bytes > PAGE_BYTES) {
            more = true;
            break;
        }
        list.push(m);
    }
    if since.is_none() {
        list.reverse();
    }
    Ok(json!({ "t": "chat_history", "room": room, "list": list, "more": more }))
}

fn read(tn: &Tenant, me: &str, req: &Value) -> R<Value> {
    let room = str_of(req, "room");
    let (members, seq, changed) = {
        let c = tn.db();
        need_member(&c, room, me)?;
        let n = c
            .execute(
                "UPDATE room_members SET read = MIN(?1, (SELECT rev FROM rooms WHERE id = ?2)) WHERE room = ?2 AND account = ?3 AND read < ?1",
                params![req["seq"].as_i64().unwrap_or(0), room, me],
            )
            .map_err(db_err)?;
        let seq: i64 = c
            .query_row("SELECT read FROM room_members WHERE room = ?1 AND account = ?2", [room, me], |r| r.get(0))
            .map_err(db_err)?;
        (member_ids(&c, room), seq, n > 0)
    };
    if changed {
        tell(tn, &members, &json!({ "t": "event", "e": "chat_read", "room": room, "account": me, "read": seq }), "");
    }
    Ok(json!({ "t": "ok" }))
}

fn typing(tn: &Tenant, me: &str, device: &str, req: &Value) -> R<Value> {
    let room = str_of(req, "room");
    let mut members = {
        let c = tn.db();
        need_member(&c, room, me)?;
        member_ids(&c, room)
    };
    members.retain(|a| a != me);
    tell(tn, &members, &json!({ "t": "event", "e": "chat_typing", "room": room, "account": me }), device);
    Ok(json!({ "t": "ok" }))
}

/// Takes one's own message back for everyone.
fn delete(tn: &Tenant, me: &str, req: &Value) -> R<Value> {
    let (room, id) = (str_of(req, "room"), str_of(req, "id"));
    let (members, msg) = {
        let mut db = tn.db();
        need_member(&db, room, me)?;
        let tx = db.transaction().map_err(db_err)?;
        let rev = next_rev(&tx, room)?;
        let n = tx
            .execute(
                "UPDATE chat SET body = '{}', extra = '', files = '[]', bytes = 0, deleted = 1, rev = ?1
                 WHERE id = ?2 AND room = ?3 AND from_account = ?4 AND kind = 'msg' AND deleted = 0",
                params![rev, id, room, me],
            )
            .map_err(db_err)?;
        if n == 0 {
            return Err(perr("not_found", "지울 수 있는 메시지가 아닙니다")); // rolls back
        }
        tx.commit().map_err(db_err)?;
        (member_ids(&db, room), message(&db, id))
    };
    let _ = std::fs::remove_dir_all(blob_dir(&tn.dir, id));
    tell(tn, &members, &json!({ "t": "event", "e": "chat", "room": room, "msg": msg }), "");
    Ok(json!({ "t": "ok" }))
}

/// Adds to one's own message what was not ready when it was sent (the preview of a link).
/// Only the device that wrote it may: E2EE binds both to that device.
fn extra(tn: &Tenant, me: &str, device: &str, req: &Value) -> R<Value> {
    let (room, id, extra) = (str_of(req, "room"), str_of(req, "id"), &req["extra"]);
    if !extra.is_object() {
        return Err(perr("bad_request", "extra가 필요합니다"));
    }
    if extra["enc"].as_str().unwrap_or("none") == "none" && tn.settings().policy.encryption == Encryption::E2ee {
        return Err(perr("policy", "이 서버는 종단간 암호화된 메시지만 받습니다"));
    }
    let s = extra.to_string();
    if s.len() > EXTRA_BYTES {
        return Err(perr("policy", "덧붙이는 내용이 너무 큽니다"));
    }
    let (members, msg) = {
        let mut db = tn.db();
        need_member(&db, room, me)?;
        let tx = db.transaction().map_err(db_err)?;
        let rev = next_rev(&tx, room)?;
        let n = tx
            .execute(
                "UPDATE chat SET extra = ?1, rev = ?2 WHERE id = ?3 AND room = ?4 AND from_account = ?5 AND from_device = ?6 AND kind = 'msg' AND deleted = 0",
                params![s, rev, id, room, me, device],
            )
            .map_err(db_err)?;
        if n == 0 {
            return Err(perr("not_found", "덧붙일 수 있는 메시지가 아닙니다")); // rolls back
        }
        tx.commit().map_err(db_err)?;
        (member_ids(&db, room), message(&db, id))
    };
    tell(tn, &members, &json!({ "t": "event", "e": "chat", "room": room, "msg": msg }), "");
    Ok(json!({ "t": "ok" }))
}

/// The person's own name, for everyone (empty: made from their devices' names again).
pub fn set_display(tn: &Tenant, account: &str, name: &str) -> R<()> {
    let name: String = name.trim().chars().take(64).collect();
    let rooms: Vec<String> = {
        let c = tn.db();
        c.execute("UPDATE accounts SET display = ?1 WHERE id = ?2", [&name, account]).map_err(db_err)?;
        c.prepare_cached("SELECT room FROM room_members WHERE account = ?1")
            .and_then(|mut st| st.query_map([account], |r| r.get(0))?.collect())
            .unwrap_or_default()
    };
    tn.contact_changed(account);
    rooms.iter().for_each(|r| room_changed(tn, r));
    Ok(())
}

// ---------------------------------------------------------------- keys (E2EE)

/// The room keys wrapped for this device, of one room or of all.
fn keys(tn: &Tenant, me: &str, device: &str, req: &Value) -> R<Value> {
    let c = tn.db();
    let list: Vec<Value> = c
        .prepare_cached(
            "SELECT k.room, k.epoch, k.from_device, k.key FROM room_keys k JOIN room_members m ON m.room = k.room AND m.account = ?1
             WHERE k.device = ?2 AND (?3 = '' OR k.room = ?3) ORDER BY k.room, k.epoch",
        )
        .and_then(|mut st| {
            st.query_map([me, device, str_of(req, "room")], |r| {
                Ok(json!({ "room": r.get::<_, String>(0)?, "epoch": r.get::<_, i64>(1)?, "from_device": r.get::<_, String>(2)?, "key": r.get::<_, String>(3)? }))
            })?
            .collect()
        })
        .map_err(db_err)?;
    Ok(json!({ "t": "chat_keys", "list": list }))
}

/// Members' devices without a key that this device has.
fn missing(tn: &Tenant, me: &str, device: &str) -> R<Value> {
    let c = tn.db();
    let list: Vec<Value> = c
        .prepare_cached(
            "SELECT k.room, k.epoch, d.id, d.account FROM room_keys k
             JOIN room_members mine ON mine.room = k.room AND mine.account = ?1
             JOIN room_members m ON m.room = k.room
             JOIN devices d ON d.account = m.account AND d.disabled = 0 AND d.pubkey != '' AND d.id NOT LIKE 'api-%'
             WHERE k.device = ?2 AND NOT EXISTS
               (SELECT 1 FROM room_keys x WHERE x.room = k.room AND x.epoch = k.epoch AND x.device = d.id)
             ORDER BY k.room, k.epoch DESC LIMIT 2000",
        )
        .and_then(|mut st| {
            st.query_map([me, device], |r| {
                Ok(json!({ "room": r.get::<_, String>(0)?, "epoch": r.get::<_, i64>(1)?, "device": r.get::<_, String>(2)?, "account": r.get::<_, String>(3)? }))
            })?
            .collect()
        })
        .map_err(db_err)?;
    Ok(json!({ "t": "chat_missing", "list": list }))
}

/// Hands wrapped keys to members' devices; with `create`, of the room's next epoch.
fn key_put(tn: &Tenant, me: &str, device: &str, req: &Value) -> R<Value> {
    let room = str_of(req, "room");
    let epoch = req["epoch"].as_i64().unwrap_or(0);
    let keys = req["keys"].as_object().ok_or_else(|| perr("bad_request", "keys가 필요합니다"))?;
    let given: Vec<String> = {
        let mut db = tn.db();
        need_member(&db, room, me)?;
        let tx = db.transaction().map_err(db_err)?;
        let current: i64 = tx.query_row("SELECT epoch FROM rooms WHERE id = ?1", [room], |r| r.get(0)).map_err(db_err)?;
        if req["create"] == true {
            if epoch != current + 1 {
                return Err(perr("epoch", "다른 기기가 먼저 새 키를 만들었습니다"));
            }
            if !keys.contains_key(device) {
                return Err(perr("bad_request", "내 기기의 키가 없습니다"));
            }
            tx.execute("UPDATE rooms SET epoch = ?1, rekey = 0 WHERE id = ?2", params![epoch, room]).map_err(db_err)?;
        } else {
            let mine = tx
                .query_row("SELECT 1 FROM room_keys WHERE room = ?1 AND epoch = ?2 AND device = ?3", params![room, epoch, device], |_| Ok(()))
                .is_ok();
            if !mine {
                return Err(perr("bad_request", "이 기기에 없는 키입니다"));
            }
        }
        let mut given = Vec::new();
        for (d, k) in keys {
            let k = k.as_str().unwrap_or("");
            if k.is_empty() || k.len() > 256 {
                return Err(perr("bad_request", "키가 올바르지 않습니다"));
            }
            // Only to devices of members; a key a device already has stays.
            let n = tx
                .execute(
                    "INSERT OR IGNORE INTO room_keys (room, epoch, device, from_device, key)
                     SELECT ?1, ?2, d.id, ?4, ?5 FROM devices d JOIN room_members m ON m.account = d.account AND m.room = ?1 WHERE d.id = ?3",
                    params![room, epoch, d, device, k],
                )
                .map_err(db_err)?;
            if n > 0 {
                given.push(d.clone());
            }
        }
        tx.commit().map_err(db_err)?;
        given
    };
    for d in given.iter().filter(|d| *d != device) {
        tn.hub.send(d, json!({ "t": "event", "e": "chat_keys", "room": room }));
    }
    if req["create"] == true {
        room_changed(tn, room);
    }
    Ok(json!({ "t": "ok" }))
}

/// A key this device could not unwrap: forgotten, so someone wraps it again.
fn key_drop(tn: &Tenant, device: &str, req: &Value) -> R<Value> {
    tn.db()
        .execute(
            "DELETE FROM room_keys WHERE room = ?1 AND epoch = ?2 AND device = ?3",
            params![str_of(req, "room"), req["epoch"].as_i64().unwrap_or(0), device],
        )
        .map_err(db_err)?;
    Ok(json!({ "t": "ok" }))
}

// ---------------------------------------------------------------- sending

struct Draft {
    id: String,
    room: String,
    body: String,
    sizes: Vec<u64>,
}

/// Checks a message before anything of it is stored. `Err(Ok(msg))`: it already is
/// (the client sent it again because it missed the answer).
fn check(tn: &Tenant, me: &str, req: &Value) -> Result<Draft, Result<Value, PErr>> {
    let s = tn.settings();
    let p = &s.policy;
    let bad = |code, m: String| Err(Err(perr(code, m)));
    let (room, id) = (str_of(req, "room").to_string(), str_of(req, "id").to_string());
    if !valid_id(&id) {
        return bad("bad_request", "메시지 ID가 올바르지 않습니다".into());
    }
    if !p.chat.enabled {
        return bad("policy", "이 Tenancy는 채팅을 쓰지 않습니다".into());
    }
    let body = &req["body"];
    if !body.is_object() {
        return bad("bad_request", "body가 필요합니다".into());
    }
    let c = tn.db();
    need_member(&c, &room, me).map_err(Err)?;
    if let Some(m) = message(&c, &id) {
        return if m["from"] == json!(me) { Err(Ok(m)) } else { bad("bad_request", "이미 쓰인 메시지 ID입니다".into()) };
    }
    let plain = body["enc"].as_str().unwrap_or("none") == "none";
    if plain && p.encryption == Encryption::E2ee {
        return bad("policy", "이 서버는 종단간 암호화된 메시지만 받습니다".into());
    }
    if !plain {
        let (epoch, rekey): (i64, bool) = c
            .query_row("SELECT epoch, rekey FROM rooms WHERE id = ?1", [&room], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| Err(db_err(e)))?;
        if rekey || body["epoch"].as_i64() != Some(epoch) {
            return bad("rekey", "채팅방의 보안 키를 새로 만들어야 합니다".into());
        }
    }
    let body_s = body.to_string();
    if body_s.len() > s.max_body_kb as usize * 1024 {
        return bad("policy", format!("메시지가 너무 깁니다 (최대 {}KB)", s.max_body_kb));
    }
    let sizes: Vec<u64> = req["files"]
        .as_array()
        .map(|a| a.iter().map(|f| f["size"].as_u64().unwrap_or(0)).collect())
        .unwrap_or_default();
    if sizes.len() > p.relay_max_files as usize {
        return bad("policy", format!("첨부파일은 {}개까지 보낼 수 있습니다", p.relay_max_files));
    }
    if sizes.iter().any(|n| *n > p.relay_max_file_size) {
        return bad("policy", format!("파일 하나의 최대 크기는 {}입니다", relay::human(p.relay_max_file_size)));
    }
    Ok(Draft { id, room, body: body_s, sizes })
}

fn commit(tn: &Tenant, me: &str, device: &str, d: &Draft) -> R<Value> {
    let (members, msg, title) = {
        let mut db = tn.db();
        // Still a member: files may have taken a while.
        need_member(&db, &d.room, me)?;
        let tx = db.transaction().map_err(db_err)?;
        let rev = next_rev(&tx, &d.room)?;
        let title = name_of(&tx, me);
        tx.execute(
            "INSERT INTO chat (id, room, seq, rev, kind, from_account, from_device, from_name, body, files, bytes, created)
             VALUES (?1, ?2, ?3, ?3, 'msg', ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                d.id, d.room, rev, me, device, title, d.body,
                serde_json::to_string(&d.sizes).unwrap_or_default(),
                d.sizes.iter().sum::<u64>() as i64,
                now_ms()
            ],
        )
        .map_err(db_err)?;
        tx.execute("UPDATE room_members SET read = ?1 WHERE room = ?2 AND account = ?3", params![rev, d.room, me]).map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        store::stat(&db, "msgs", 1);
        store::stat(&db, "bytes", d.sizes.iter().sum::<u64>() as i64);
        (member_ids(&db, &d.room), message(&db, &d.id), title)
    };
    tell(tn, &members, &json!({ "t": "event", "e": "chat", "room": d.room, "msg": msg }), "");
    push::chat(tn, me, &d.room, msg.as_ref().and_then(|m| m["seq"].as_i64()).unwrap_or(0), &title, &serde_json::from_str(&d.body).unwrap_or_default());
    Ok(json!({ "t": "chat_sent", "msg": msg }))
}

/// A message without attachments, on the control connection.
fn send(tn: &Tenant, me: &str, device: &str, req: &Value) -> R<Value> {
    match check(tn, me, req) {
        Ok(d) if d.sizes.is_empty() => commit(tn, me, device, &d),
        Ok(_) => Err(perr("bad_request", "첨부파일은 전송 연결로 보내야 합니다")),
        Err(Ok(msg)) => Ok(json!({ "t": "chat_sent", "msg": msg })),
        Err(Err(e)) => Err(e),
    }
}

/// A message with attachments, on a transfer connection: `ready`, the bytes, `chat_sent`.
pub async fn send_files(server: &crate::Server, tn: &Tenant, io: &mut Box<dyn Io>, me: &str, device: &str, req: &Value) -> Result<(), String> {
    let rid = req["rid"].clone();
    let answer = |r: R<Value>| match r {
        Ok(v) => relay::with_rid(v, &rid),
        Err(e) => relay::err_frame(&rid, &e),
    };
    let d = match check(tn, me, req) {
        Ok(d) => d,
        Err(r) => return frame::write(io, &answer(r.map(|m| json!({ "t": "chat_sent", "msg": m })))).await,
    };
    if let Err(e) = relay::check_quota(server, tn, me, d.sizes.iter().sum()) {
        return frame::write(io, &answer(Err(e))).await;
    }
    frame::write(io, &answer(Ok(json!({ "t": "ready" })))).await?;
    // Received apart from its final place: the same message may be on its way twice.
    let tmp = blob_dir(&tn.dir, &format!("{}.{}", d.id, store::new_id()));
    let dir = blob_dir(&tn.dir, &d.id);
    let stored = async {
        receive_files(io, &tmp, &d.sizes).await?;
        if dir.exists() {
            return Err("duplicate".to_string());
        }
        tokio::fs::rename(&tmp, &dir).await.map_err(|e| e.to_string())
    }
    .await;
    if let Err(e) = stored {
        let _ = tokio::fs::remove_dir_all(&tmp).await;
        return Err(e);
    }
    let r = commit(tn, me, device, &d);
    if r.is_err() {
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
    frame::write(io, &answer(r)).await
}

/// One attachment of a message: a header, then its bytes.
pub async fn fetch(tn: &Tenant, io: &mut Box<dyn Io>, me: &str, req: &Value) -> Result<(), String> {
    let rid = &req["rid"];
    let id = str_of(req, "id").to_string();
    let idx = req["idx"].as_u64().unwrap_or(0) as usize;
    let size = {
        let c = tn.db();
        c.query_row(
            "SELECT c.files FROM chat c JOIN room_members m ON m.room = c.room AND m.account = ?2 WHERE c.id = ?1 AND c.files_gone = 0 AND c.seq > m.cleared",
            [&id, me],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .and_then(|f| serde_json::from_str::<Vec<u64>>(&f).ok())
        .and_then(|f| f.get(idx).copied())
    };
    let file = match size {
        Some(_) => tokio::fs::File::open(blob_dir(&tn.dir, &id).join(idx.to_string())).await.ok(),
        None => None,
    };
    let (Some(size), Some(mut f)) = (size, file) else {
        let e = perr("not_found", "첨부파일이 없거나 보관 기간이 지났습니다");
        return frame::write(io, &relay::err_frame(rid, &e)).await;
    };
    frame::write(io, &json!({ "t": "chat_file", "rid": rid, "size": size })).await?;
    let mut buf = vec![0u8; 256 * 1024];
    let mut left = size;
    while left > 0 {
        let want = left.min(buf.len() as u64) as usize;
        let n = f.read(&mut buf[..want]).await.map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("stored file is truncated".into());
        }
        timeout(IO_TIMEOUT, io.write_all(&buf[..n])).await.map_err(|_| "timeout".to_string())?.map_err(|e| e.to_string())?;
        left -= n as u64;
    }
    io.flush().await.map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- cleanup

fn drop_empty_rooms(tn: &Tenant) {
    let c = tn.db();
    let ids: Vec<String> = c
        .prepare("SELECT c.id FROM chat c WHERE c.files != '[]' AND NOT EXISTS (SELECT 1 FROM room_members m WHERE m.room = c.room)")
        .and_then(|mut st| st.query_map([], |r| r.get(0))?.collect())
        .unwrap_or_default();
    for id in ids {
        let _ = std::fs::remove_dir_all(blob_dir(&tn.dir, &id));
    }
    let _ = c.execute("DELETE FROM rooms WHERE NOT EXISTS (SELECT 1 FROM room_members m WHERE m.room = rooms.id)", []);
}

/// Applies the policy's chat retention. Returns (attachments dropped, messages dropped).
pub fn sweep(tn: &Tenant, now: i64) -> (usize, usize) {
    drop_empty_rooms(tn);
    let p = tn.settings().policy.chat;
    let c = tn.db();
    let old = |days: u32, cond: &str| -> Vec<String> {
        if days == 0 {
            return vec![];
        }
        c.prepare(&format!("SELECT id FROM chat WHERE created < ?1 AND {cond}"))
            .and_then(|mut st| st.query_map([now - days as i64 * DAY], |r| r.get(0))?.collect())
            .unwrap_or_default()
    };
    let files = old(p.files_days, "files != '[]' AND files_gone = 0");
    for id in &files {
        let _ = std::fs::remove_dir_all(blob_dir(&tn.dir, id));
        let _ = c.execute("UPDATE chat SET files_gone = 1 WHERE id = ?1", [id]);
    }
    let texts = old(p.text_days, "1");
    for id in &texts {
        let _ = std::fs::remove_dir_all(blob_dir(&tn.dir, id));
        let _ = c.execute("DELETE FROM chat WHERE id = ?1", [id]);
    }
    (files.len(), texts.len())
}

/// Attachment folders without a message (an upload the server was stopped during).
pub fn clean_partial(tn: &Tenant) {
    let Ok(rd) = std::fs::read_dir(tn.dir.join("chat")) else { return };
    let c = tn.db();
    for e in rd.flatten() {
        let id = e.file_name().to_string_lossy().into_owned();
        if c.query_row("SELECT 1 FROM chat WHERE id = ?1", [&id], |_| Ok(())).is_err() {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}
