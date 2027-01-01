//! The conversations on this device, for searching and for looking through what was shared
//! (`history.db`). The server is asked for each message once, a page at a time in the
//! background, and never searches anything itself; chat.rs feeds this as messages come.
//! Shared by the desktop and mobile clients.

use crate::chat::Msg;
use crate::preview;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Mutex;
use unicode_normalization::UnicodeNormalization;

/// Pictures the chat shows as such (chat.rs PICTURE_MAX); larger ones are files.
const PICTURE_MAX: u64 = 30 * 1024 * 1024;
const PICTURES: [&str; 9] = ["png", "jpg", "jpeg", "jfif", "gif", "webp", "heic", "heif", "hif"];
const VIDEOS: [&str; 10] = ["mp4", "m4v", "mov", "webm", "mkv", "avi", "wmv", "3gp", "mpg", "mpeg"];

pub struct History {
    db: Mutex<Connection>,
}

/// How much of a room is here: everything from message `low` on, with changes up to `synced`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Extent {
    pub low: i64,
    pub synced: i64,
    /// Nothing older is on the server.
    pub done: bool,
}

/// As it is compared: lower case, and Korean in one form (file names from Macs come apart).
pub fn fold(s: &str) -> String {
    s.nfc().collect::<String>().to_lowercase()
}

/// "image", "video" or "" for other files.
pub fn kind_of(name: &str, size: u64) -> &'static str {
    let ext = name.rsplit_once('.').map(|x| x.1.to_ascii_lowercase()).unwrap_or_default();
    if PICTURES.contains(&ext.as_str()) && size <= PICTURE_MAX {
        "image"
    } else if VIDEOS.contains(&ext.as_str()) {
        "video"
    } else {
        ""
    }
}

/// What can be found in a message.
pub fn hay(m: &Msg) -> String {
    if m.kind != "msg" || m.deleted || m.locked {
        return String::new();
    }
    let mut s = m.text.clone();
    for f in &m.files {
        s.push('\n');
        s.push_str(f["name"].as_str().unwrap_or(""));
    }
    for k in ["title", "site"] {
        if let Some(t) = m.preview[k].as_str() {
            s.push('\n');
            s.push_str(t);
        }
    }
    fold(&s)
}

/// The words of a query; a message has to contain all of them.
pub fn words(q: &str) -> Vec<String> {
    fold(q).split_whitespace().map(str::to_string).collect()
}

/// Does this message have anything of `kind` ("image", "video" or "link")?
pub fn shares(m: &Msg, kind: &str) -> bool {
    if m.kind != "msg" || m.deleted || m.locked {
        return false;
    }
    match kind {
        "link" => !preview::links(&m.text).is_empty(),
        _ => !m.files_expired && m.files.iter().any(|f| kind_of(f["name"].as_str().unwrap_or(""), f["size"].as_u64().unwrap_or(0)) == kind),
    }
}

impl History {
    /// A damaged file is started over: the server still has everything.
    pub fn open(dir: &Path) -> Self {
        let p = dir.join("history.db");
        let c = Self::connect(&p).or_else(|_| {
            for end in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(dir.join(format!("history.db{end}")));
            }
            Self::connect(&p)
        });
        let c = c.or_else(|_| Connection::open_in_memory().and_then(Self::prepare)).expect("sqlite");
        Self { db: Mutex::new(c) }
    }

    fn connect(p: &Path) -> rusqlite::Result<Connection> {
        Self::prepare(Connection::open(p)?)
    }

    fn prepare(c: Connection) -> rusqlite::Result<Connection> {
        c.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS msgs (conn TEXT NOT NULL, room TEXT NOT NULL, seq INTEGER NOT NULL, id TEXT NOT NULL, ts INTEGER NOT NULL,
               locked INTEGER NOT NULL, hay TEXT NOT NULL, json TEXT NOT NULL);
             CREATE UNIQUE INDEX IF NOT EXISTS msgs_seq ON msgs(conn, room, seq);
             CREATE INDEX IF NOT EXISTS msgs_id ON msgs(id);
             CREATE INDEX IF NOT EXISTS msgs_ts ON msgs(ts);
             CREATE TABLE IF NOT EXISTS media (conn TEXT NOT NULL, room TEXT NOT NULL, kind TEXT NOT NULL, seq INTEGER NOT NULL,
               PRIMARY KEY (conn, room, kind, seq)) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS rooms (conn TEXT NOT NULL, room TEXT NOT NULL, low INTEGER NOT NULL, synced INTEGER NOT NULL, done INTEGER NOT NULL,
               PRIMARY KEY (conn, room)) WITHOUT ROWID;",
        )?;
        c.query_row("SELECT COUNT(*) FROM rooms", [], |r| r.get::<_, i64>(0))?;
        Ok(c)
    }

    /// New and changed messages.
    pub fn put(&self, conn: &str, room: &str, msgs: &[Msg]) {
        let mut db = self.db.lock().unwrap();
        let r = (|| -> rusqlite::Result<()> {
            let tx = db.transaction()?;
            for m in msgs {
                tx.prepare_cached("DELETE FROM media WHERE conn = ?1 AND room = ?2 AND seq = ?3")?.execute(params![conn, room, m.seq])?;
                tx.prepare_cached("INSERT OR REPLACE INTO msgs (conn, room, seq, id, ts, locked, hay, json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)")?
                    .execute(params![conn, room, m.seq, m.id, m.ts, m.locked, hay(m), json!(m).to_string()])?;
                for kind in ["image", "video", "link"] {
                    if shares(m, kind) {
                        tx.prepare_cached("INSERT OR REPLACE INTO media (conn, room, kind, seq) VALUES (?1, ?2, ?3, ?4)")?.execute(params![conn, room, kind, m.seq])?;
                    }
                }
            }
            tx.commit()
        })();
        if let Err(e) = r {
            eprintln!("history: {e}");
        }
    }

    pub fn extent(&self, conn: &str, room: &str) -> Option<Extent> {
        let db = self.db.lock().unwrap();
        db.query_row("SELECT low, synced, done FROM rooms WHERE conn = ?1 AND room = ?2", [conn, room], |r| {
            Ok(Extent { low: r.get(0)?, synced: r.get(1)?, done: r.get(2)? })
        })
        .optional()
        .ok()
        .flatten()
    }

    pub fn set_extent(&self, conn: &str, room: &str, e: Extent) {
        let _ = self.db.lock().unwrap().execute(
            "INSERT OR REPLACE INTO rooms (conn, room, low, synced, done) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![conn, room, e.low, e.synced, e.done],
        );
    }

    /// Change `rev` was put in. Returns whether nothing before it is missing.
    pub fn saw(&self, conn: &str, room: &str, rev: i64) -> bool {
        let db = self.db.lock().unwrap();
        let n = db.execute("UPDATE rooms SET synced = ?3 WHERE conn = ?1 AND room = ?2 AND synced = ?3 - 1", params![conn, room, rev]).unwrap_or(0);
        n > 0
            || db
                .query_row("SELECT synced >= ?3 FROM rooms WHERE conn = ?1 AND room = ?2", params![conn, room, rev], |r| r.get(0))
                .unwrap_or(false)
    }

    /// Messages that wait for a key.
    pub fn locked(&self, conn: &str) -> Vec<(String, Msg)> {
        self.rows("SELECT room, json FROM msgs WHERE conn = ?1 AND locked = 1", &[&conn])
    }

    fn rows(&self, sql: &str, args: &[&dyn rusqlite::ToSql]) -> Vec<(String, Msg)> {
        let db = self.db.lock().unwrap();
        let r = db.prepare_cached(sql).and_then(|mut st| {
            st.query_map(params_from_iter(args), |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()
        });
        r.unwrap_or_default().into_iter().filter_map(|(a, j)| Some((a, serde_json::from_str(&j).ok()?))).collect()
    }

    pub fn find(&self, conn: &str, room: &str, id: &str) -> Option<Msg> {
        self.rows("SELECT room, json FROM msgs WHERE id = ?3 AND conn = ?1 AND room = ?2", &[&conn, &room, &id]).pop().map(|x| x.1)
    }

    /// Messages up to `seq` (the last `before` of them) and after it (`after`), the oldest
    /// first, and whether there are more on either side.
    pub fn around(&self, conn: &str, room: &str, seq: i64, before: usize, after: usize) -> (Vec<Msg>, bool, bool) {
        let (b, a) = (before as i64 + 1, after as i64 + 1);
        let mut old = self.rows("SELECT room, json FROM msgs WHERE conn = ?1 AND room = ?2 AND seq <= ?3 ORDER BY seq DESC LIMIT ?4", &[&conn, &room, &seq, &b]);
        let mut new = self.rows("SELECT room, json FROM msgs WHERE conn = ?1 AND room = ?2 AND seq > ?3 ORDER BY seq LIMIT ?4", &[&conn, &room, &seq, &a]);
        let more = (old.len() > before, new.len() > after);
        old.truncate(before);
        new.truncate(after);
        old.reverse();
        (old.into_iter().chain(new).map(|x| x.1).collect(), more.0, more.1)
    }

    /// The latest messages with all the words, older than `before` (a time), as (connection,
    /// room, message). Empty `conn` and `room`: everywhere.
    pub fn search(&self, conn: &str, room: &str, q: &str, before: i64, limit: usize) -> Vec<(String, String, Msg)> {
        let words = words(q);
        if words.is_empty() {
            return vec![];
        }
        let mut sql = "SELECT conn, room, json FROM msgs WHERE ts < ? AND hay != ''".to_string();
        let mut args: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(before)];
        for (col, v) in [("conn", conn), ("room", room)] {
            if !v.is_empty() {
                sql += &format!(" AND {col} = ?");
                args.push(Box::new(v.to_string()));
            }
        }
        for w in words {
            sql += " AND instr(hay, ?) > 0";
            args.push(Box::new(w));
        }
        sql += &format!(" ORDER BY ts DESC LIMIT {limit}");
        let db = self.db.lock().unwrap();
        let r = db.prepare_cached(&sql).and_then(|mut st| {
            st.query_map(params_from_iter(args.iter()), |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()
        });
        r.unwrap_or_default().into_iter().filter_map(|(c, r, j)| Some((c, r, serde_json::from_str(&j).ok()?))).collect()
    }

    /// Messages with something of `kind`, the latest first, before message `before`.
    pub fn media(&self, conn: &str, room: &str, kind: &str, before: i64, limit: usize) -> Vec<Msg> {
        let sql = "SELECT m.room, m.json FROM media x JOIN msgs m ON m.conn = x.conn AND m.room = x.room AND m.seq = x.seq
                   WHERE x.conn = ?1 AND x.room = ?2 AND x.kind = ?3 AND x.seq < ?4 ORDER BY x.seq DESC LIMIT ?5";
        self.rows(sql, &[&conn, &room, &kind, &before, &(limit as i64)]).into_iter().map(|x| x.1).collect()
    }

    fn drop_where(&self, cond: &str, args: &[&dyn rusqlite::ToSql], tables: &[&str]) {
        let db = self.db.lock().unwrap();
        for t in tables {
            let _ = db.execute(&format!("DELETE FROM {t} WHERE {cond}"), params_from_iter(args));
        }
    }

    pub fn drop_conn(&self, conn: &str) {
        self.drop_where("conn = ?1", &[&conn], &["msgs", "media", "rooms"]);
    }

    pub fn drop_room(&self, conn: &str, room: &str) {
        self.drop_where("conn = ?1 AND room = ?2", &[&conn, &room], &["msgs", "media", "rooms"]);
    }

    /// The user deleted the conversation up to `seq`.
    pub fn drop_until(&self, conn: &str, room: &str, seq: i64) {
        self.drop_where("conn = ?1 AND room = ?2 AND seq <= ?3", &[&conn, &room, &seq], &["msgs", "media"]);
    }

    /// The server keeps nothing older than this.
    pub fn drop_before(&self, conn: &str, ts: i64) {
        self.drop_where("conn = ?1 AND seq IN (SELECT seq FROM msgs m WHERE m.conn = media.conn AND m.room = media.room AND m.ts < ?2)", &[&conn, &ts], &["media"]);
        self.drop_where("conn = ?1 AND ts < ?2", &[&conn, &ts], &["msgs"]);
    }
}

/// For the page: what a search found.
pub fn hit(conn: &str, room: &str, m: &Msg) -> Value {
    let files: Vec<&str> = m.files.iter().filter_map(|f| f["name"].as_str()).collect();
    json!({ "conn": conn, "room": room, "id": m.id, "seq": m.seq, "ts": m.ts, "from": m.from, "from_name": m.from_name, "text": m.text, "files": files })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(seq: i64, text: &str, files: &[&str]) -> Msg {
        Msg {
            id: format!("id{seq}"), seq, rev: seq, kind: "msg".into(), ts: seq * 10, text: text.into(),
            files: files.iter().map(|n| json!({ "name": n, "size": 5 })).collect(), ..Default::default()
        }
    }

    fn open() -> History {
        History { db: Mutex::new(History::prepare(Connection::open_in_memory().unwrap()).unwrap()) }
    }

    #[test]
    fn finds_messages() {
        let h = open();
        let apart: String = "회의록.pdf".nfd().collect();
        h.put("c", "r", &[msg(1, "내일 회의 자료", &[]), msg(2, "Hello 100% World", &[]), msg(3, "", &[&apart]), msg(4, "https://example.com/a 보세요", &["a.PNG", "b.jpg", "c.mov"])]);
        h.put("c", "other", &[msg(1, "다른 방 회의", &[])]);
        let ids = |v: Vec<(String, String, Msg)>| v.into_iter().map(|x| (x.1, x.2.seq)).collect::<Vec<_>>();
        assert_eq!(ids(h.search("c", "r", "회의", i64::MAX, 10)), [("r".into(), 3), ("r".into(), 1)], "part of a word, and names from Macs");
        assert_eq!(h.search("", "", "회의", i64::MAX, 10).len(), 3);
        assert_eq!(ids(h.search("", "", "자료 회의", i64::MAX, 10)), [("r".into(), 1)], "all the words");
        assert_eq!(h.search("c", "r", "hello 0%", i64::MAX, 10).len(), 1);
        assert_eq!(h.search("c", "r", "%", i64::MAX, 10).len(), 1, "no wildcards");
        assert!(h.search("c", "r", " ", i64::MAX, 10).is_empty());
        assert_eq!(ids(h.search("c", "r", "회의", 30, 10)), [("r".into(), 1)], "the next page");
        for (kind, n) in [("image", 1), ("video", 1), ("link", 1)] {
            assert_eq!(h.media("c", "r", kind, i64::MAX, 10).len(), n, "{kind}");
        }
        // Deleted: nothing of it is found, its place stays.
        h.put("c", "r", &[Msg { deleted: true, ..msg(4, "", &[]) }]);
        assert!(h.media("c", "r", "image", i64::MAX, 10).is_empty() && h.search("c", "r", "보세요", i64::MAX, 10).is_empty());
        let (v, older, newer) = h.around("c", "r", 3, 2, 5);
        assert_eq!((v.iter().map(|m| m.seq).collect::<Vec<_>>(), older, newer), (vec![2, 3, 4], true, false));
        h.drop_until("c", "r", 2);
        assert!(h.find("c", "r", "id2").is_none() && h.find("c", "r", "id3").is_some());
        h.put("c", "r", &[msg(5, "", &["x.png"])]);
        h.drop_before("c", 60);
        assert!(h.media("c", "r", "image", i64::MAX, 10).is_empty() && h.search("", "", "회의", i64::MAX, 9).is_empty());
    }

    #[test]
    fn knows_what_is_missing() {
        let h = open();
        assert!(!h.saw("c", "r", 5), "not started");
        h.set_extent("c", "r", Extent { low: 3, synced: 4, done: false });
        assert!(h.saw("c", "r", 5) && h.saw("c", "r", 5) && !h.saw("c", "r", 7));
        assert_eq!(h.extent("c", "r"), Some(Extent { low: 3, synced: 5, done: false }));
    }

    /// `cargo test --release -- --ignored search_speed --nocapture`
    #[test]
    #[ignore]
    fn search_speed() {
        let dir = std::env::temp_dir().join("pm-history-speed");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let h = History::open(&dir);
        let t = std::time::Instant::now();
        for r in 0..20 {
            let v: Vec<Msg> = (0..10_000).map(|i| msg(i, &format!("{i}번째 메시지입니다. 오늘 오후 회의에서 이야기한 내용을 다시 정리해서 보내 드립니다 {}", i * 7919 % 10007), &[])).collect();
            h.put("c", &format!("r{r}"), &v);
        }
        println!("200,000 messages stored in {:?}", t.elapsed());
        for q in ["없는단어", "9999", "회의"] {
            let t = std::time::Instant::now();
            println!("{q}: {} in {:?}", h.search("", "", q, i64::MAX, 50).len(), t.elapsed());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
