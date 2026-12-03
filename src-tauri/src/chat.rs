//! Чат и группы (SPEC 3.3).
//!
//! - Сообщение подписано ключом автора, поэтому его можно пересылать через других:
//!   подделать или изменить по дороге нельзя.
//! - История лежит в SQLite у каждого. При встрече двое обмениваются тем, чего нет у другого:
//!   «вот последнее, что я видел от каждого автора, пришли новее».
//! - Группа: название и список участников. Менять может только участник группы,
//!   изменение подписано им. Группа «Общий» есть у всех, в неё входят все принятые.

use std::{collections::HashMap, path::Path, sync::Mutex};

use anyhow::Result;
use iroh::{PublicKey, SecretKey, Signature};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

pub const GENERAL: &str = "general";
const MSG_CTX: &[u8] = b"tuman/msg/v1\0";
const GROUP_CTX: &[u8] = b"tuman/group/v1\0";
pub const MAX_TEXT: usize = 4000;

fn signing_bytes(ctx: &[u8], v: &impl Serialize) -> Vec<u8> {
    let mut b = ctx.to_vec();
    b.extend(serde_json::to_vec(v).expect("сериализация"));
    b
}

pub fn random_id() -> String {
    let mut b = [0u8; 12];
    getrandom::fill(&mut b).expect("нет источника случайных чисел");
    data_encoding::HEXLOWER.encode(&b)
}

/// Вложение (картинка, гифка, файл). Само содержимое передаётся отдельно (шаг 10).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Attachment {
    pub kind: String,
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Msg {
    pub id: String,
    pub group: String,
    pub author: PublicKey,
    pub ts: u64,
    pub text: String,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SignedMsg {
    pub msg: Msg,
    pub sig: Signature,
}

impl SignedMsg {
    pub fn new(key: &SecretKey, msg: Msg) -> Self {
        let sig = key.sign(&signing_bytes(MSG_CTX, &msg));
        Self { msg, sig }
    }
    pub fn verify(&self) -> bool {
        self.msg.text.chars().count() <= MAX_TEXT
            && self.msg.attachments.len() <= 10
            && self.msg.id.len() <= 64
            && self.msg.author.verify(&signing_bytes(MSG_CTX, &self.msg), &self.sig).is_ok()
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Group {
    pub id: String,
    pub name: String,
    pub created_by: PublicKey,
    pub members: Vec<PublicKey>,
    pub rev: u64,
    pub editor: PublicKey,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SignedGroup {
    pub group: Group,
    pub sig: Signature,
}

impl SignedGroup {
    pub fn new(key: &SecretKey, group: Group) -> Self {
        let sig = key.sign(&signing_bytes(GROUP_CTX, &group));
        Self { group, sig }
    }
    fn verify(&self) -> bool {
        let g = &self.group;
        g.name.chars().count() <= 32
            && g.members.len() <= 64
            && g.members.contains(&g.editor)
            && g.editor.verify(&signing_bytes(GROUP_CTX, g), &self.sig).is_ok()
    }
}

/// База на диске: история и группы.
pub struct Store {
    db: Mutex<Connection>,
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self> {
        Self::from_conn(Connection::open(dir.join("tuman.db"))?)
    }
    pub fn in_memory() -> Result<Self> {
        Self::from_conn(Connection::open_in_memory()?)
    }
    fn from_conn(db: Connection) -> Result<Self> {
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS messages(
                id TEXT PRIMARY KEY, grp TEXT NOT NULL, author TEXT NOT NULL, ts INTEGER NOT NULL, json TEXT NOT NULL);
             CREATE INDEX IF NOT EXISTS messages_grp_ts ON messages(grp, ts);
             CREATE INDEX IF NOT EXISTS messages_author_ts ON messages(author, ts);
             CREATE TABLE IF NOT EXISTS groups(id TEXT PRIMARY KEY, json TEXT NOT NULL);",
        )?;
        Ok(Self { db: Mutex::new(db) })
    }

    /// Сохранить сообщение. true, если его раньше не было.
    pub fn insert(&self, m: &SignedMsg) -> bool {
        let json = serde_json::to_string(m).unwrap_or_default();
        self.db
            .lock()
            .unwrap()
            .execute(
                "INSERT OR IGNORE INTO messages(id, grp, author, ts, json) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![m.msg.id, m.msg.group, m.msg.author.to_string(), m.msg.ts as i64, json],
            )
            .map(|n| n > 0)
            .unwrap_or(false)
    }

    /// Последние `limit` сообщений группы, от старых к новым.
    pub fn recent(&self, group: &str, limit: usize) -> Vec<SignedMsg> {
        let db = self.db.lock().unwrap();
        let mut st = db
            .prepare("SELECT json FROM messages WHERE grp = ?1 ORDER BY ts DESC, id DESC LIMIT ?2")
            .unwrap();
        let mut v: Vec<SignedMsg> = st
            .query_map(params![group, limit as i64], |r| r.get::<_, String>(0))
            .unwrap()
            .filter_map(|j| j.ok().and_then(|j| serde_json::from_str(&j).ok()))
            .collect();
        v.reverse();
        v
    }

    /// Самое свежее время сообщения от каждого автора: «вот что я уже видел».
    pub fn have(&self) -> HashMap<String, u64> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare("SELECT author, MAX(ts) FROM messages GROUP BY author").unwrap();
        st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64)))
            .unwrap()
            .filter_map(|x| x.ok())
            .collect()
    }

    /// Всё, что новее того, что видел собеседник. Только из разрешённых ему групп.
    pub fn missing_for(&self, have: &HashMap<String, u64>, allowed: impl Fn(&str) -> bool, limit: usize) -> Vec<SignedMsg> {
        let db = self.db.lock().unwrap();
        let mut authors = db.prepare("SELECT DISTINCT author FROM messages").unwrap();
        let authors: Vec<String> = authors.query_map([], |r| r.get(0)).unwrap().filter_map(|x| x.ok()).collect();
        let mut st = db
            .prepare("SELECT json, grp FROM messages WHERE author = ?1 AND ts > ?2 ORDER BY ts LIMIT ?3")
            .unwrap();
        let mut out = Vec::new();
        for a in authors {
            let since = have.get(&a).copied().unwrap_or(0) as i64;
            let rows = st
                .query_map(params![a, since, limit as i64], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .unwrap();
            for (json, grp) in rows.flatten() {
                if allowed(&grp) {
                    if let Ok(m) = serde_json::from_str(&json) {
                        out.push(m);
                    }
                }
            }
            if out.len() >= limit {
                break;
            }
        }
        out
    }

    /// Есть ли в группе сообщение с этим файлом (кому можно отдавать файл).
    pub fn references(&self, group: &str, hash: &str) -> bool {
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return false;
        }
        self.db
            .lock()
            .unwrap()
            .query_row(
                "SELECT 1 FROM messages WHERE grp = ?1 AND json LIKE ?2 LIMIT 1",
                params![group, format!("%{hash}%")],
                |_| Ok(()),
            )
            .is_ok()
    }

    pub fn group(&self, id: &str) -> Option<SignedGroup> {
        self.db
            .lock()
            .unwrap()
            .query_row("SELECT json FROM groups WHERE id = ?1", params![id], |r| r.get::<_, String>(0))
            .optional()
            .ok()
            .flatten()
            .and_then(|j| serde_json::from_str(&j).ok())
    }

    pub fn groups(&self) -> Vec<SignedGroup> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare("SELECT json FROM groups").unwrap();
        st.query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .filter_map(|j| j.ok().and_then(|j| serde_json::from_str(&j).ok()))
            .collect()
    }

    /// Принять новую версию группы, если её прислал участник группы и она новее.
    pub fn accept_group(&self, g: &SignedGroup) -> bool {
        if g.group.id == GENERAL || !g.verify() {
            return false;
        }
        match self.group(&g.group.id) {
            None => {
                if g.group.editor != g.group.created_by {
                    return false;
                }
            }
            Some(old) => {
                if !old.group.members.contains(&g.group.editor) {
                    return false;
                }
                let newer = g.group.rev > old.group.rev
                    || (g.group.rev == old.group.rev && g.sig.to_bytes() > old.sig.to_bytes());
                if !newer {
                    return false;
                }
            }
        }
        let json = serde_json::to_string(g).unwrap_or_default();
        self.db
            .lock()
            .unwrap()
            .execute("INSERT OR REPLACE INTO groups(id, json) VALUES (?1, ?2)", params![g.group.id, json])
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_and_groups() {
        let s = Store::in_memory().unwrap();
        let a = SecretKey::generate();
        let b = SecretKey::generate();
        let m = |k: &SecretKey, ts: u64, g: &str| {
            SignedMsg::new(k, Msg { id: random_id(), group: g.into(), author: k.public(), ts, text: format!("t{ts}"), attachments: vec![] })
        };

        // Подпись: изменённый текст не проходит.
        let mut forged = m(&a, 1, GENERAL);
        assert!(forged.verify());
        forged.msg.text = "подмена".into();
        assert!(!forged.verify());

        let m1 = m(&a, 10, GENERAL);
        assert!(s.insert(&m1));
        assert!(!s.insert(&m1), "второй раз не сохраняется");
        s.insert(&m(&a, 20, GENERAL));
        s.insert(&m(&b, 15, "cs"));
        assert_eq!(s.recent(GENERAL, 10).iter().map(|x| x.msg.ts).collect::<Vec<_>>(), vec![10, 20]);

        // Синхронизация: видел от A до 10, от B ничего; группу cs не дают.
        let have = HashMap::from([(a.public().to_string(), 10u64)]);
        let miss = s.missing_for(&have, |g| g == GENERAL, 100);
        assert_eq!(miss.iter().map(|x| x.msg.ts).collect::<Vec<_>>(), vec![20]);

        // Группы: создаёт только создатель, меняет только участник, старое не перетирает новое.
        let g1 = Group { id: "cs".into(), name: "CS".into(), created_by: a.public(), members: vec![a.public()], rev: 1, editor: a.public() };
        assert!(!s.accept_group(&SignedGroup::new(&b, Group { editor: b.public(), members: vec![b.public()], ..g1.clone() })));
        assert!(s.accept_group(&SignedGroup::new(&a, g1.clone())));
        let by_b = Group { members: vec![a.public(), b.public()], rev: 2, editor: b.public(), ..g1.clone() };
        assert!(!s.accept_group(&SignedGroup::new(&b, by_b)), "B не в группе, добавить себя не может");
        let g2 = Group { members: vec![a.public(), b.public()], rev: 2, ..g1.clone() };
        assert!(s.accept_group(&SignedGroup::new(&a, g2)));
        assert!(!s.accept_group(&SignedGroup::new(&a, g1)), "старая версия не перетирает новую");
        assert_eq!(s.group("cs").unwrap().group.members.len(), 2);
    }
}
