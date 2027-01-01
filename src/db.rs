// SQLite (WAL) persistence for sessions, chat history & handoff snapshots.
// Runs on a dedicated worker thread (see main.rs) so the GTK/WebKit UI thread
// never blocks on disk or query work.
use crate::store::{now_iso, Account, Memory, MEMORY_MAX_CHARS};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub const HANDOFF_TAIL_MESSAGES: usize = 14;

#[derive(Clone, Debug)]
pub struct HandoffInput {
    pub req_id: u64,
    pub from_account_id: String,
    pub from_email: String,
    pub to_account_id: String,
    pub to_email: String,
    pub transcript: String,
    pub uuid: String,
    pub name: String,
    pub updated_at: String,
    pub messages: Vec<(String, String)>,
    pub tail_n: usize,
}

#[derive(Clone, Debug)]
pub struct BulkInput {
    pub req_id: u64,
    pub ids: Vec<String>,
    pub max_messages: usize,
    pub handoff: bool,
}

pub struct Db {
    conn: Connection,
}

pub fn fnv1a(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

fn msg_hash(role: &str, content: &str) -> String {
    fnv1a(&format!("{}\u{1f}{}", role.trim(), content.trim()))
}

pub fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max).collect();
    format!("{cut}…")
}

/// Split the legacy transcript format ("[User]\n...\n\n[Assistant]\n...") into messages.
pub fn parse_transcript(transcript: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut role = String::new();
    let mut buf = String::new();
    for line in transcript.lines() {
        let t = line.trim();
        let is_role = t.len() >= 3
            && t.starts_with('[')
            && t.ends_with(']')
            && {
                let inner = &t[1..t.len() - 1];
                inner.len() <= 20
                    && inner
                        .chars()
                        .all(|c| c.is_ascii_alphabetic() || c == ' ' || c == '_')
            };
        if is_role {
            if !buf.trim().is_empty() {
                let r = if role.is_empty() { "User".to_string() } else { role.clone() };
                out.push((r, buf.trim().to_string()));
            }
            role = t[1..t.len() - 1].to_string();
            buf.clear();
        } else {
            buf.push_str(line);
            buf.push('\n');
        }
    }
    if !buf.trim().is_empty() {
        let r = if role.is_empty() { "User".to_string() } else { role };
        out.push((r, buf.trim().to_string()));
    }
    if out.is_empty() && !transcript.trim().is_empty() {
        out.push(("User".to_string(), transcript.trim().to_string()));
    }
    out
}

pub fn summarize_messages(messages: &[(String, String)]) -> String {
    if messages.is_empty() {
        return String::new();
    }
    let first_user = messages
        .iter()
        .find(|(r, _)| r.eq_ignore_ascii_case("user") || r.eq_ignore_ascii_case("human"))
        .map(|(_, c)| c.clone())
        .unwrap_or_default();
    let last_user = messages
        .iter()
        .rev()
        .find(|(r, _)| r.eq_ignore_ascii_case("user") || r.eq_ignore_ascii_case("human"))
        .map(|(_, c)| c.clone())
        .unwrap_or_default();
    let last_any = messages.last().map(|(_, c)| c.clone()).unwrap_or_default();
    let mut parts: Vec<String> = Vec::new();
    if !first_user.trim().is_empty() {
        parts.push(format!("Awal: {}", truncate_chars(first_user.trim(), 260)));
    }
    if !last_user.trim().is_empty() && last_user != first_user {
        parts.push(format!("Topik terakhir: {}", truncate_chars(last_user.trim(), 320)));
    }
    if !last_any.trim().is_empty() && last_any != last_user {
        parts.push(format!("Jawaban terakhir: {}", truncate_chars(last_any.trim(), 320)));
    }
    if parts.is_empty() {
        format!("Ringkasan: {}", truncate_chars(last_any.trim(), 500))
    } else {
        format!("Ringkasan percakapan ({} pesan). {}", messages.len(), parts.join(" | "))
    }
}

fn format_lines(messages: &[(String, String)]) -> String {
    let mut out = String::new();
    for (role, content) in messages {
        let nm = match role.to_ascii_lowercase().as_str() {
            "user" | "human" => "User",
            "assistant" => "Assistant",
            "system" => "System",
            _ => role.as_str(),
        };
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push('[');
        out.push_str(nm);
        out.push_str("]\n");
        out.push_str(content.trim());
    }
    out
}

pub const PRD_MAX_CHARS: usize = 1500;

pub fn prd_file_name(conversation_id: &str) -> String {
    let mut s = String::new();
    for ch in conversation_id.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            s.push(ch);
        } else {
            s.push('_');
        }
    }
    if s.len() > 120 {
        let cut = s.len() - 120;
        s = s[cut..].to_string();
    }
    format!("{s}.md")
}

/// Compact per-session PRD (goal / summary / last status / next step) so
/// loading a session costs ~1.5k chars instead of the whole transcript.
pub fn build_prd(
    conversation_id: &str,
    name: &str,
    account_email: &str,
    updated_at: &str,
    summary: &str,
    total_msgs: i64,
    msgs: &[(String, String)],
) -> String {
    let first_user = msgs
        .iter()
        .find(|(r, _)| r.eq_ignore_ascii_case("user") || r.eq_ignore_ascii_case("human"))
        .map(|(_, c)| c.trim().to_string())
        .unwrap_or_default();
    let last_user = msgs
        .iter()
        .rev()
        .find(|(r, _)| r.eq_ignore_ascii_case("user") || r.eq_ignore_ascii_case("human"))
        .map(|(_, c)| c.trim().to_string())
        .unwrap_or_default();
    let last_assistant = msgs
        .iter()
        .rev()
        .find(|(r, _)| r.eq_ignore_ascii_case("assistant"))
        .map(|(_, c)| c.trim().to_string())
        .unwrap_or_default();
    let squash = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
    let title = if name.trim().is_empty() { "(tanpa judul)" } else { name.trim() };
    let mut out = String::new();
    out.push_str(&format!("# PRD — {title}\n"));
    out.push_str(&format!(
        "sesi: {} | akun: {} | update: {} | {} pesan\n",
        conversation_id, account_email, updated_at, total_msgs
    ));
    if !first_user.is_empty() {
        out.push_str("\n## Tujuan\n");
        out.push_str(truncate_chars(&squash(&first_user), 240).as_str());
        out.push('\n');
    }
    if !summary.trim().is_empty() {
        out.push_str("\n## Ringkasan\n");
        out.push_str(truncate_chars(&squash(summary), 420).as_str());
        out.push('\n');
    }
    if !last_user.is_empty() && last_user != first_user {
        out.push_str("\n## Permintaan terakhir\n");
        out.push_str(truncate_chars(&squash(&last_user), 200).as_str());
        out.push('\n');
    }
    if !last_assistant.is_empty() {
        out.push_str("\n## Status terakhir\n");
        out.push_str(truncate_chars(&squash(&last_assistant), 300).as_str());
        out.push('\n');
    }
    if out.chars().count() > PRD_MAX_CHARS {
        truncate_chars(&out, PRD_MAX_CHARS)
    } else {
        out
    }
}

fn cap_transcript(s: &str) -> String {
    let trimmed = s.trim().to_string();
    if trimmed.len() <= MEMORY_MAX_CHARS {
        return trimmed;
    }
    let mut cut = trimmed.len() - MEMORY_MAX_CHARS;
    while cut < trimmed.len() && !trimmed.is_char_boundary(cut) {
        cut += 1;
    }
    format!("...(konteks lama dipangkas)...\n{}", &trimmed[cut..])
}

impl Db {
    pub fn open(path: &Path) -> Result<Db, String> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path).map_err(|e| format!("open db: {e}"))?;
        conn.busy_timeout(std::time::Duration::from_millis(3000))
            .map_err(|e| e.to_string())?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA foreign_keys=ON;
             CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT);
             CREATE TABLE IF NOT EXISTS profiles (
                account_id TEXT PRIMARY KEY,
                email TEXT,
                profile_dir TEXT,
                account_uuid TEXT,
                org_uuid TEXT,
                status TEXT,
                cookies_json TEXT,
                storage_json TEXT,
                updated_at TEXT
             );
             CREATE TABLE IF NOT EXISTS conversations (
                id TEXT PRIMARY KEY,
                account_id TEXT,
                account_email TEXT,
                conversation_uuid TEXT,
                name TEXT,
                summary TEXT,
                updated_at TEXT,
                created_at TEXT,
                message_count INTEGER DEFAULT 0,
                token_estimate INTEGER DEFAULT 0,
                source TEXT DEFAULT 'capture',
                prd TEXT DEFAULT '',
                group_id TEXT DEFAULT ''
             );
             CREATE INDEX IF NOT EXISTS idx_conv_account ON conversations(account_id);
             CREATE INDEX IF NOT EXISTS idx_conv_email ON conversations(account_email);
             CREATE INDEX IF NOT EXISTS idx_conv_updated ON conversations(updated_at);
             CREATE TABLE IF NOT EXISTS messages (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                conversation_id TEXT NOT NULL,
                account_id TEXT,
                role TEXT NOT NULL,
                content TEXT NOT NULL,
                seq INTEGER NOT NULL DEFAULT 0,
                hash TEXT NOT NULL,
                created_at TEXT,
                UNIQUE(conversation_id, hash)
             );
             CREATE INDEX IF NOT EXISTS idx_msg_conv ON messages(conversation_id, seq);
             CREATE TABLE IF NOT EXISTS handoff_snapshots (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                from_account_id TEXT,
                to_account_id TEXT,
                conversation_id TEXT,
                summary TEXT,
                messages_json TEXT,
                token_estimate INTEGER DEFAULT 0,
                created_at TEXT,
                applied INTEGER DEFAULT 0
             );
             INSERT OR IGNORE INTO meta(key, value) VALUES ('schema_version', '3');",
        )
        .map_err(|e| format!("schema: {e}"))?;
        let _ = conn.execute("ALTER TABLE conversations ADD COLUMN prd TEXT DEFAULT ''", []);
        let _ = conn.execute(
            "ALTER TABLE conversations ADD COLUMN group_id TEXT DEFAULT ''",
            [],
        );
        let _ = conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_conv_group ON conversations(group_id)",
            [],
        );
        Ok(Db { conn })
    }

    /// Import legacy JSON files once (safe: never deletes the originals).
    pub fn migrate_legacy(&mut self, root: &Path, accounts: &[Account]) -> String {
        let mut imported = 0usize;
        let already: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM conversations", [], |r| r.get(0))
            .unwrap_or(0);
        if already > 0 {
            return "skip (already migrated)".to_string();
        }
        let mut transcript = std::fs::read_to_string(root.join("last_chat.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| v.get("transcript").and_then(|x| x.as_str()).map(|s| s.to_string()))
            .unwrap_or_default();
        let memv = std::fs::read_to_string(root.join("memory.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .unwrap_or(Value::Null);
        if transcript.trim().is_empty() {
            transcript = memv
                .get("transcript")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
        }
        if transcript.trim().is_empty() {
            return "no legacy data".to_string();
        }
        let email = memv
            .get("from_email")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let acc = accounts
            .iter()
            .find(|a| a.email == email || a.status == "active")
            .or_else(|| accounts.first());
        let account_id = acc.map(|a| a.id.clone()).unwrap_or_else(|| "legacy".to_string());
        let account_email = if email.is_empty() {
            acc.map(|a| a.email.clone()).unwrap_or_default()
        } else {
            email
        };
        let uuid = memv.get("uuid").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let name = memv.get("name").and_then(|x| x.as_str()).unwrap_or("Legacy memory").to_string();
        let updated = memv
            .get("conversation_updated_at")
            .and_then(|x| x.as_str())
            .or_else(|| memv.get("saved_at").and_then(|x| x.as_str()))
            .unwrap_or("")
            .to_string();
        let msgs = parse_transcript(&transcript);
        if let Ok(ins) = self.upsert_conversation(
            &account_id,
            &account_email,
            &uuid,
            &name,
            &updated,
            &transcript,
            &msgs,
            "legacy",
        ) {
            imported = ins;
        }
        format!("imported legacy conversation ({imported} messages)")
    }

    /// Write per-account profile folders (cookies/meta) and mirror into profiles table.
    pub fn sync_profiles(&self, root: &Path, accounts: &[Account]) -> Result<(), String> {
        let now = now_iso();
        for a in accounts {
            if a.id.is_empty() {
                continue;
            }
            let dir = root.join("profiles").join(&a.id);
            let _ = std::fs::create_dir_all(&dir);
            let cookies_val = json!({
                "account_id": a.id,
                "email": a.email,
                "account_uuid": a.account_uuid,
                "org_uuid": a.org_uuid,
                "cookies": a.cookies,
            });
            let meta_val = json!({
                "account_id": a.id,
                "email": a.email,
                "status": a.status,
                "account_uuid": a.account_uuid,
                "org_uuid": a.org_uuid,
                "added_at": a.added_at,
                "last_used": a.last_used,
                "last_limited": a.last_limited,
                "limited_at": a.limited_at,
                "notes": a.notes,
                "profile_dir": dir.to_string_lossy(),
                "updated_at": now,
            });
            if let Ok(s) = serde_json::to_string_pretty(&cookies_val) {
                let _ = std::fs::write(dir.join("cookies.json"), s);
            }
            if let Ok(s) = serde_json::to_string_pretty(&meta_val) {
                let _ = std::fs::write(dir.join("meta.json"), s);
            }
            let cookies_json = serde_json::to_string(&a.cookies).unwrap_or_else(|_| "{}".into());
            self.conn
                .execute(
                    "INSERT INTO profiles(account_id,email,profile_dir,account_uuid,org_uuid,status,cookies_json,updated_at)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
                     ON CONFLICT(account_id) DO UPDATE SET
                        email=excluded.email, profile_dir=excluded.profile_dir,
                        account_uuid=excluded.account_uuid, org_uuid=excluded.org_uuid,
                        status=excluded.status, cookies_json=excluded.cookies_json,
                        updated_at=excluded.updated_at",
                    params![
                        a.id,
                        a.email,
                        dir.to_string_lossy(),
                        a.account_uuid,
                        a.org_uuid,
                        a.status,
                        cookies_json,
                        now
                    ],
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn save_storage(&self, root: &Path, account_id: &str, storage_json: &str) {
        if account_id.is_empty() {
            return;
        }
        let dir = root.join("profiles").join(account_id);
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("storage.json"), storage_json);
        let _ = self.conn.execute(
            "UPDATE profiles SET storage_json=?1, updated_at=?2 WHERE account_id=?3",
            params![storage_json, now_iso(), account_id],
        );
    }

    pub fn upsert_conversation(
        &mut self,
        account_id: &str,
        account_email: &str,
        conversation_uuid: &str,
        name: &str,
        updated_at: &str,
        transcript: &str,
        messages: &[(String, String)],
        source: &str,
    ) -> Result<usize, String> {
        let now = now_iso();
        let conv_id = if conversation_uuid.trim().is_empty() {
            format!("{account_id}:latest")
        } else {
            format!("{account_id}:{conversation_uuid}")
        };
        let msgs: Vec<(String, String)> = if messages.is_empty() {
            parse_transcript(transcript)
        } else {
            messages.to_vec()
        };
        let summary = summarize_messages(&msgs);
        let total_chars: usize = msgs.iter().map(|(_, c)| c.chars().count()).sum();
        let existing_name: Option<String> = self
            .conn
            .query_row("SELECT name FROM conversations WHERE id=?1", params![conv_id], |r| r.get(0))
            .optional()
            .map_err(|e| e.to_string())?;
        let eff_name = if name.trim().is_empty() {
            existing_name.unwrap_or_default()
        } else {
            name.to_string()
        };
        let eff_updated = if updated_at.is_empty() {
            now.clone()
        } else {
            updated_at.to_string()
        };
        let tokens = (total_chars / 4).max(1) as i64;
        let tx = self.conn.transaction().map_err(|e| e.to_string())?;
        let created: Option<String> = tx
            .query_row("SELECT created_at FROM conversations WHERE id=?1", params![conv_id], |r| r.get(0))
            .optional()
            .map_err(|e| e.to_string())?;
        let created_at = created.unwrap_or_else(|| if updated_at.is_empty() { now.clone() } else { updated_at.to_string() });
        tx.execute(
            "INSERT INTO conversations(id,account_id,account_email,conversation_uuid,name,summary,updated_at,created_at,message_count,token_estimate,source)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,0,?9,?10)
             ON CONFLICT(id) DO UPDATE SET
                account_email=excluded.account_email, name=CASE WHEN excluded.name!='' THEN excluded.name ELSE conversations.name END,
                summary=excluded.summary, updated_at=CASE WHEN excluded.updated_at!='' THEN excluded.updated_at ELSE conversations.updated_at END,
                source=excluded.source",
            params![conv_id, account_id, account_email, conversation_uuid, name, summary, updated_at, created_at, tokens, source],
        )
        .map_err(|e| e.to_string())?;
        let mut inserted = 0usize;
        for (i, (role, content)) in msgs.iter().enumerate() {
            if content.trim().is_empty() {
                continue;
            }
            let h = msg_hash(role, content);
            let n = tx
                .execute(
                    "INSERT OR IGNORE INTO messages(conversation_id,account_id,role,content,seq,hash,created_at)
                     VALUES(?1,?2,?3,?4,?5,?6,?7)",
                    params![conv_id, account_id, role, content, i as i64, h, now],
                )
                .map_err(|e| e.to_string())?;
            inserted += n;
        }
        let (cnt, chars): (i64, i64) = tx
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(LENGTH(content)),0) FROM messages WHERE conversation_id=?1",
                params![conv_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|e| e.to_string())?;
        let mut all_msgs: Vec<(String, String)> = Vec::new();
        {
            let mut mstmt = tx
                .prepare("SELECT role, content FROM messages WHERE conversation_id=?1 ORDER BY seq ASC, id ASC LIMIT 300")
                .map_err(|e| e.to_string())?;
            let mrows = mstmt
                .query_map(params![conv_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(|e| e.to_string())?;
            for row in mrows.flatten() {
                all_msgs.push(row);
            }
        }
        let prd = build_prd(&conv_id, &eff_name, account_email, &eff_updated, &summary, cnt, &all_msgs);
        tx.execute(
            "UPDATE conversations SET message_count=?1, token_estimate=?2, prd=?3 WHERE id=?4",
            params![cnt, (chars / 4).max(1), prd, conv_id],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(inserted)
    }

    pub fn list_sessions(
        &self,
        q: &str,
        account: &str,
        since: &str,
        offset: i64,
        limit: i64,
    ) -> Result<(Vec<Value>, i64), String> {
        struct ConvRow {
            id: String,
            account_id: String,
            account_email: String,
            name: String,
            summary: String,
            updated_at: String,
            message_count: i64,
            token_estimate: i64,
            group_id: String,
        }
        // Kumpulan sesi kecil (ratusan baris) — grouping lintas akun dilakukan di
        // memori supaya satu sesi logis = satu baris walau dipakai >1 akun.
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, COALESCE(account_id,''), COALESCE(account_email,''), COALESCE(name,''),
                        COALESCE(summary,''), COALESCE(updated_at,''), COALESCE(message_count,0),
                        COALESCE(token_estimate,0), COALESCE(group_id,'')
                 FROM conversations ORDER BY updated_at DESC, id DESC",
            )
            .map_err(|e| e.to_string())?;
        let all: Vec<ConvRow> = stmt
            .query_map([], |r| {
                Ok(ConvRow {
                    id: r.get(0)?,
                    account_id: r.get(1)?,
                    account_email: r.get(2)?,
                    name: r.get(3)?,
                    summary: r.get(4)?,
                    updated_at: r.get(5)?,
                    message_count: r.get(6)?,
                    token_estimate: r.get(7)?,
                    group_id: r.get(8)?,
                })
            })
            .map_err(|e| e.to_string())?
            .filter_map(|r| r.ok())
            .collect();
        let mut order: Vec<String> = Vec::new();
        let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, r) in all.iter().enumerate() {
            let key = if r.group_id.trim().is_empty() {
                r.id.clone()
            } else {
                r.group_id.clone()
            };
            if !groups.contains_key(&key) {
                order.push(key.clone());
            }
            groups.entry(key).or_default().push(i);
        }
        let ql = q.trim().to_lowercase();
        let acct = account.trim();
        let since_s = since.trim();
        let mut filtered: Vec<(String, Vec<usize>)> = Vec::new();
        for key in order {
            let idxs = groups.remove(&key).unwrap_or_default();
            if idxs.is_empty() {
                continue;
            }
            let rep = &all[idxs[0]];
            if !ql.is_empty() {
                let hit = idxs.iter().any(|&i| {
                    let m = &all[i];
                    m.name.to_lowercase().contains(&ql)
                        || m.summary.to_lowercase().contains(&ql)
                        || m.account_email.to_lowercase().contains(&ql)
                });
                if !hit {
                    continue;
                }
            }
            if !acct.is_empty() {
                let hit = idxs.iter().any(|&i| {
                    all[i].account_id == acct || all[i].account_email == acct
                });
                if !hit {
                    continue;
                }
            }
            if !since_s.is_empty() && rep.updated_at.as_str() < since_s {
                continue;
            }
            filtered.push((key, idxs));
        }
        let total = filtered.len() as i64;
        let skip = offset.max(0) as usize;
        let take = limit.max(1) as usize;
        let mut out: Vec<Value> = Vec::new();
        for (key, idxs) in filtered.into_iter().skip(skip).take(take) {
            let rep = &all[idxs[0]];
            let mut accounts: Vec<String> = Vec::new();
            let mut account_ids: Vec<String> = Vec::new();
            let mut msg_count = 0i64;
            let mut tok = 0i64;
            let mut name = String::new();
            let mut summary = String::new();
            for &i in &idxs {
                let m = &all[i];
                if !m.account_email.is_empty() && !accounts.contains(&m.account_email) {
                    accounts.push(m.account_email.clone());
                }
                if !m.account_id.is_empty() && !account_ids.contains(&m.account_id) {
                    account_ids.push(m.account_id.clone());
                }
                if m.message_count > msg_count {
                    msg_count = m.message_count;
                }
                if m.token_estimate > tok {
                    tok = m.token_estimate;
                }
                if name.is_empty() && !m.name.is_empty() {
                    name = m.name.clone();
                }
                if summary.is_empty() && !m.summary.is_empty() {
                    summary = m.summary.clone();
                }
            }
            if !rep.name.is_empty() {
                name = rep.name.clone();
            }
            if !rep.summary.is_empty() {
                summary = rep.summary.clone();
            }
            let mut preview = truncate_chars(&summary.replace('\n', " "), 160);
            if summary.is_empty() {
                let last: Option<String> = self
                    .conn
                    .query_row(
                        "SELECT content FROM messages WHERE conversation_id=?1 ORDER BY seq DESC, id DESC LIMIT 1",
                        params![rep.id],
                        |r| r.get(0),
                    )
                    .optional()
                    .ok()
                    .flatten();
                if let Some(l) = last {
                    preview = truncate_chars(&l.replace('\n', " "), 160);
                }
            }
            out.push(json!({
                "id": rep.id,
                "account_id": rep.account_id,
                "account_email": rep.account_email,
                "accounts": accounts,
                "account_ids": account_ids,
                "group_id": key,
                "name": name,
                "summary": summary,
                "updated_at": rep.updated_at,
                "message_count": msg_count,
                "token_estimate": tok,
                "preview": preview,
            }));
        }
        Ok((out, total))
    }

    pub fn session_detail(&self, conversation_id: &str, limit: i64, tail: bool) -> Result<Vec<Value>, String> {
        let group: String = self
            .conn
            .query_row(
                "SELECT COALESCE(group_id,'') FROM conversations WHERE id=?1",
                params![conversation_id],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
            .unwrap_or_default();
        if group.trim().is_empty() {
            let sql = if tail {
                "SELECT role, content, created_at FROM messages WHERE conversation_id=?1 ORDER BY seq DESC, id DESC LIMIT ?2"
            } else {
                "SELECT role, content, created_at FROM messages WHERE conversation_id=?1 ORDER BY seq ASC, id ASC LIMIT ?2"
            };
            let mut stmt = self.conn.prepare(sql).map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![conversation_id, limit], |r| {
                    Ok(json!({
                        "role": r.get::<_, String>(0)?,
                        "content": r.get::<_, String>(1)?,
                        "created_at": r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    }))
                })
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(|e| e.to_string())?);
            }
            if tail {
                out.reverse();
            }
            return Ok(out);
        }
        // Sesi grup: gabungkan pesan semua akun anggota, dedupe by hash, urut seq rep.
        let mut mstmt = self
            .conn
            .prepare(
                "SELECT id FROM conversations WHERE group_id=?1 OR id=?1 ORDER BY updated_at DESC, id DESC",
            )
            .map_err(|e| e.to_string())?;
        let members: Vec<String> = mstmt
            .query_map(params![group], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?
            .filter_map(|r| r.ok())
            .collect();
        if members.len() <= 1 {
            let sql = if tail {
                "SELECT role, content, created_at FROM messages WHERE conversation_id=?1 ORDER BY seq DESC, id DESC LIMIT ?2"
            } else {
                "SELECT role, content, created_at FROM messages WHERE conversation_id=?1 ORDER BY seq ASC, id ASC LIMIT ?2"
            };
            let mut stmt = self.conn.prepare(sql).map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![conversation_id, limit], |r| {
                    Ok(json!({
                        "role": r.get::<_, String>(0)?,
                        "content": r.get::<_, String>(1)?,
                        "created_at": r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    }))
                })
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(|e| e.to_string())?);
            }
            if tail {
                out.reverse();
            }
            return Ok(out);
        }
        struct M {
            role: String,
            content: String,
            created_at: String,
            seq: i64,
            prio: usize,
            id: i64,
        }
        let mut seen: HashMap<String, M> = HashMap::new();
        for (prio, mid) in members.iter().enumerate() {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT role, content, COALESCE(created_at,''), seq, hash, id FROM messages
                     WHERE conversation_id=?1 ORDER BY seq ASC, id ASC LIMIT 1000",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![mid], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, i64>(5)?,
                    ))
                })
                .map_err(|e| e.to_string())?;
            for row in rows.flatten() {
                let (role, content, created_at, seq, hash, id) = row;
                let replace = match seen.get(&hash) {
                    None => true,
                    Some(prev) => prio < prev.prio,
                };
                if replace {
                    seen.insert(
                        hash,
                        M {
                            role,
                            content,
                            created_at,
                            seq,
                            prio,
                            id,
                        },
                    );
                }
            }
        }
        let mut vec: Vec<M> = seen.into_values().collect();
        vec.sort_by(|a, b| {
            (a.prio != 0, a.seq, a.id).cmp(&(b.prio != 0, b.seq, b.id))
        });
        let n = vec.len();
        let start = if tail {
            n.saturating_sub(limit.max(1) as usize)
        } else {
            0
        };
        let end = if tail {
            n
        } else {
            (limit.max(1) as usize).min(n)
        };
        Ok(vec[start..end]
            .iter()
            .map(|m| {
                json!({
                    "role": m.role,
                    "content": m.content,
                    "created_at": m.created_at,
                })
            })
            .collect())
    }

    /// Tautkan conversation akun lama ke conversation baru hasil hot-swap.
    /// Semua anggota grup berbagi satu `group_id`; pesan lama disalin ke conv
    /// baru (hash dedupe) sehingga sesi logis tetap satu baris di daftar.
    pub fn link_conversations(
        &mut self,
        old_account_id: &str,
        old_email: &str,
        old_uuid: &str,
        new_account_id: &str,
        new_email: &str,
        new_uuid: &str,
    ) -> Result<Value, String> {
        let now = now_iso();
        let new_acc = new_account_id.trim();
        let new_em = new_email.trim();
        let new_uu = new_uuid.trim();
        if new_acc.is_empty() || new_uu.is_empty() {
            return Err("akun/uuid tujuan kosong".into());
        }
        let new_id = format!("{new_acc}:{new_uu}");
        let old_acc = old_account_id.trim();
        let old_em = old_email.trim();
        let old_uu = old_uuid.trim();
        // cari conversation lama: exact id dulu, fallback uuid+email/account
        let mut old_row: Option<(String, String, String, String)> = None;
        if !old_acc.is_empty() && !old_uu.is_empty() {
            let oid = format!("{old_acc}:{old_uu}");
            old_row = self
                .conn
                .query_row(
                    "SELECT id, COALESCE(name,''), COALESCE(group_id,''), COALESCE(updated_at,'') FROM conversations WHERE id=?1",
                    params![oid],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
        }
        if old_row.is_none() && !old_uu.is_empty() {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT id, COALESCE(name,''), COALESCE(group_id,''), COALESCE(updated_at,'')
                     FROM conversations WHERE conversation_uuid=?1 AND (account_email=?2 OR account_id=?3)
                     ORDER BY updated_at DESC LIMIT 1",
                )
                .map_err(|e| e.to_string())?;
            old_row = stmt
                .query_row(params![old_uu, old_em, old_acc], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .optional()
                .map_err(|e| e.to_string())?;
        }
        if let Some((oid, _, _, _)) = &old_row {
            if *oid == new_id {
                return Ok(json!({"ok": true, "same": true, "group_id": old_row.as_ref().map(|r| if r.2.is_empty() { r.0.clone() } else { r.2.clone() }).unwrap_or_default()}));
            }
        }
        // Kalau conv lama belum pernah tersinkron, siapkan placeholder agar
        // sync berikutnya masuk ke grup yang sama (tidak jadi sesi duplikat).
        let mut old_acc_resolved = old_acc.to_string();
        if old_row.is_none() && !old_uu.is_empty() && (!old_acc.is_empty() || !old_em.is_empty()) {
            if old_acc_resolved.is_empty() {
                old_acc_resolved = self
                    .conn
                    .query_row(
                        "SELECT account_id FROM profiles WHERE email=?1 LIMIT 1",
                        params![old_em],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()
                    .ok()
                    .flatten()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| format!("email:{old_em}"));
            }
            let oid = format!("{old_acc_resolved}:{old_uu}");
            if oid != new_id {
                old_row = Some((oid, String::new(), String::new(), String::new()));
            }
        }
        let group_key = match &old_row {
            Some((oid, _, g, _)) => {
                if g.trim().is_empty() {
                    oid.clone()
                } else {
                    g.clone()
                }
            }
            None => String::new(),
        };
        let old_name = old_row.as_ref().map(|r| r.1.clone()).unwrap_or_default();
        let old_updated = old_row.as_ref().map(|r| r.3.clone()).unwrap_or_default();
        let tx = self.conn.transaction().map_err(|e| e.to_string())?;
        let mut copied = 0usize;
        if !group_key.is_empty() {
            if let Some((oid, _, _, _)) = &old_row {
                if !old_uu.is_empty() && !old_acc_resolved.is_empty() {
                    tx.execute(
                        "INSERT OR IGNORE INTO conversations(id,account_id,account_email,conversation_uuid,name,summary,updated_at,created_at,message_count,token_estimate,source,group_id)
                         VALUES(?1,?2,?3,?4,'','',?5,?6,0,0,'alias-old',?7)",
                        params![oid, old_acc_resolved, old_em, old_uu, now, now, group_key],
                    )
                    .map_err(|e| e.to_string())?;
                }
                tx.execute(
                    "UPDATE conversations SET group_id=?1 WHERE id=?2 OR id=?3 OR group_id=?1",
                    params![group_key, oid, new_id],
                )
                .map_err(|e| e.to_string())?;
            }
        }
        let exists: Option<String> = tx
            .query_row(
                "SELECT id FROM conversations WHERE id=?1",
                params![new_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let created_at = if old_updated.is_empty() {
            now.clone()
        } else {
            old_updated.clone()
        };
        if exists.is_none() {
            tx.execute(
                "INSERT INTO conversations(id,account_id,account_email,conversation_uuid,name,summary,updated_at,created_at,message_count,token_estimate,source,group_id)
                 VALUES(?1,?2,?3,?4,?5,'',?6,?7,0,0,'alias',?8)",
                params![new_id, new_acc, new_em, new_uu, old_name, now, created_at, group_key],
            )
            .map_err(|e| e.to_string())?;
        } else if !group_key.is_empty() {
            tx.execute(
                "UPDATE conversations SET group_id=?1 WHERE id=?2",
                params![group_key, new_id],
            )
            .map_err(|e| e.to_string())?;
        }
        if !group_key.is_empty() {
            let mut mstmt = tx
                .prepare(
                    "SELECT id FROM conversations WHERE (group_id=?1 OR id=?1) AND id<>?2",
                )
                .map_err(|e| e.to_string())?;
            let member_ids: Vec<String> = mstmt
                .query_map(params![group_key, new_id], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?
                .filter_map(|r| r.ok())
                .collect();
            drop(mstmt);
            for mid in member_ids {
                let n = tx
                    .execute(
                        "INSERT OR IGNORE INTO messages(conversation_id,account_id,role,content,seq,hash,created_at)
                         SELECT ?1, ?2, role, content, seq, hash, COALESCE(created_at,'') FROM messages WHERE conversation_id=?3 ORDER BY seq ASC, id ASC",
                        params![new_id, new_acc, mid],
                    )
                    .map_err(|e| e.to_string())?;
                copied += n;
            }
        }
        // hitung ulang statistik + PRD conversation baru dari semua pesan tergabung
        let (cnt, chars): (i64, i64) = tx
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(LENGTH(content)),0) FROM messages WHERE conversation_id=?1",
                params![new_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|e| e.to_string())?;
        let mut all_msgs: Vec<(String, String)> = Vec::new();
        {
            let mut astmt = tx
                .prepare("SELECT role, content FROM messages WHERE conversation_id=?1 ORDER BY seq ASC, id ASC LIMIT 300")
                .map_err(|e| e.to_string())?;
            let arows = astmt
                .query_map(params![new_id], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(|e| e.to_string())?;
            for row in arows.flatten() {
                all_msgs.push(row);
            }
        }
        let summary = summarize_messages(&all_msgs);
        let cur_name: String = tx
            .query_row(
                "SELECT COALESCE(name,'') FROM conversations WHERE id=?1",
                params![new_id],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
            .unwrap_or_default();
        let eff_name = if !cur_name.trim().is_empty() {
            cur_name
        } else {
            old_name
        };
        let prd = build_prd(&new_id, &eff_name, new_em, &now, &summary, cnt, &all_msgs);
        tx.execute(
            "UPDATE conversations SET summary=?1, message_count=?2, token_estimate=?3, prd=?4,
                    name=CASE WHEN COALESCE(name,'')='' THEN ?5 ELSE name END
             WHERE id=?6",
            params![summary, cnt, (chars / 4).max(1), prd, eff_name, new_id],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(json!({
            "ok": true,
            "group_id": group_key,
            "old_id": old_row.as_ref().map(|r| r.0.clone()).unwrap_or_default(),
            "new_id": new_id,
            "new_uuid": new_uu,
            "messages": cnt,
            "copied": copied,
        }))
    }

    pub fn conversation_prd(&self, conversation_id: &str) -> Option<String> {
        self.conn
            .query_row(
                "SELECT prd FROM conversations WHERE id=?1",
                params![conversation_id],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()
            .ok()
            .flatten()
            .flatten()
            .filter(|p| !p.trim().is_empty())
    }

    pub fn rebuild_prd(&self, conversation_id: &str) -> Option<String> {
        let row: Option<(String, String, String, String, String)> = self
            .conn
            .query_row(
                "SELECT COALESCE(name,''), COALESCE(account_email,''), COALESCE(updated_at,''), COALESCE(summary,''), COALESCE(message_count,0) FROM conversations WHERE id=?1",
                params![conversation_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4).unwrap_or(0).to_string(),
                    ))
                },
            )
            .optional()
            .ok()
            .flatten();
        let (name, email, updated, summary, cnt_s) = row?;
        let cnt: i64 = cnt_s.parse().unwrap_or(0);
        let msgs = self
            .session_detail(conversation_id, 300, false)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|m| {
                let role = m.get("role").and_then(|x| x.as_str()).unwrap_or("User").to_string();
                let content = m.get("content").and_then(|x| x.as_str()).unwrap_or("").to_string();
                if content.trim().is_empty() { None } else { Some((role, content)) }
            })
            .collect::<Vec<_>>();
        let prd = build_prd(conversation_id, &name, &email, &updated, &summary, cnt, &msgs);
        let _ = self.conn.execute(
            "UPDATE conversations SET prd=?1 WHERE id=?2",
            params![prd, conversation_id],
        );
        Some(prd)
    }

    pub fn prd_markdown(&self, conversation_id: &str) -> Option<String> {
        self.conversation_prd(conversation_id)
            .or_else(|| self.rebuild_prd(conversation_id))
    }

    /// Write <root>/prds/<conv>.md for every conversation in the DB.
    pub fn write_prds(&self, root: &Path) -> usize {
        let dir = root.join("prds");
        let _ = std::fs::create_dir_all(&dir);
        let mut ids: Vec<String> = Vec::new();
        if let Ok(mut stmt) = self.conn.prepare("SELECT id FROM conversations ORDER BY updated_at DESC LIMIT 500") {
            if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
                for id in rows.flatten() {
                    ids.push(id);
                }
            }
        }
        let mut written = 0usize;
        for id in ids {
            if let Some(prd) = self.prd_markdown(&id) {
                let path = dir.join(prd_file_name(&id));
                if std::fs::write(&path, prd).is_ok() {
                    written += 1;
                }
            }
        }
        written
    }

    pub fn write_prd_file(&self, root: &Path, conversation_id: &str) -> bool {
        let Some(prd) = self.prd_markdown(conversation_id) else { return false; };
        let dir = root.join("prds");
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join(prd_file_name(conversation_id)), prd).is_ok()
    }

    /// Numbered compact catalog of saved sessions (for the prompt + picker).
    pub fn catalog(&self, limit: i64) -> Result<Value, String> {
        let (mut rows, total) = self.list_sessions("", "", "", 0, limit)?;
        for (i, r) in rows.iter_mut().enumerate() {
            if let Some(o) = r.as_object_mut() {
                o.insert("index".to_string(), json!(i as i64 + 1));
            }
        }
        Ok(json!({ "rows": rows, "total": total }))
    }

    /// Resolve a user request like "load sesi 2" / "load sesi yang bikin app"
    /// into a compact handoff transcript (summary + tail messages).
    pub fn resolve_context(
        &self,
        index: Option<i64>,
        query: &str,
        max_messages: usize,
        handoff: bool,
    ) -> Result<Value, String> {
        let limit_n = max_messages.clamp(1, 200) as i64;
        let mut chosen: Option<Value> = None;
        let q = query.trim();
        if !q.is_empty() {
            let (rows, _) = self.list_sessions(q, "", "", 0, 1)?;
            chosen = rows.into_iter().next();
            if chosen.is_none() {
                let stop = ["yang", "dan", "di", "ke", "dari", "untuk", "aku", "saya", "gua", "gue", "load", "muat", "buka", "sesi", "session", "chat", "tolong", "dong", "ya", "itu", "tadi", "the", "and"];
                let words: Vec<String> = q
                    .to_lowercase()
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|w| w.len() >= 3 && !stop.contains(w))
                    .map(|w| w.to_string())
                    .collect();
                let mut best: Option<(usize, Value)> = None;
                let (all, _) = self.list_sessions("", "", "", 0, 200)?;
                for r in all {
                    let hay = format!(
                        "{} {} {} {}",
                        r.get("name").and_then(|x| x.as_str()).unwrap_or(""),
                        r.get("summary").and_then(|x| x.as_str()).unwrap_or(""),
                        r.get("preview").and_then(|x| x.as_str()).unwrap_or(""),
                        r.get("account_email").and_then(|x| x.as_str()).unwrap_or("")
                    )
                    .to_lowercase();
                    let mut score = 0usize;
                    for w in &words {
                        if hay.contains(w.as_str()) {
                            score += 1;
                        } else if w == "app" && hay.contains("aplikasi") {
                            score += 1;
                        } else if w == "web" && hay.contains("website") {
                            score += 1;
                        }
                    }
                    if score > 0 {
                        let better = best.as_ref().map(|(bs, _)| score > *bs).unwrap_or(true);
                        if better {
                            best = Some((score, r));
                        }
                    }
                }
                chosen = best.map(|(_, r)| r);
            }
        }
        if chosen.is_none() {
            if let Some(idx) = index {
                if idx < 1 {
                    return Err("nomor sesi tidak valid".into());
                }
                let (rows, total) = self.list_sessions("", "", "", idx - 1, 1)?;
                if let Some(r) = rows.into_iter().next() {
                    chosen = Some(r);
                } else {
                    return Err(format!("sesi #{idx} tidak ditemukan (total {total})"));
                }
            }
        }
        if chosen.is_none() && q.is_empty() {
            return Err("nomor/query sesi kosong".into());
        }
        let Some(row) = chosen else {
            return Err(format!("tidak ada sesi yang cocok dengan '{}'", query.trim()));
        };
        let id = row.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let name = row.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let account_email = row.get("account_email").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let updated_at = row.get("updated_at").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let summary = row.get("summary").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let total_msgs = row.get("message_count").and_then(|x| x.as_i64()).unwrap_or(0);
        let msgs = self.session_detail(&id, limit_n, true)?;
        let mut pairs: Vec<(String, String)> = Vec::new();
        for m in &msgs {
            let role = m.get("role").and_then(|x| x.as_str()).unwrap_or("User").to_string();
            let content = m.get("content").and_then(|x| x.as_str()).unwrap_or("").to_string();
            if !content.trim().is_empty() {
                pairs.push((role, content));
            }
        }
        let body = if handoff {
            // Rebuild dari pesan tergabung (grup lintas akun) supaya konteks selalu
            // terbaru walau anggota grup lain baru tersinkron belakangan.
            let fresh = self
                .rebuild_prd(&id)
                .filter(|p| !p.trim().is_empty())
                .or_else(|| self.prd_markdown(&id));
            if let Some(prd) = fresh {
                if !prd.trim().is_empty() {
                    prd
                } else {
                    let mut out = String::new();
                    if !summary.trim().is_empty() {
                        out.push_str("[Ringkasan]\n");
                        out.push_str(summary.trim());
                        out.push_str("\n\n");
                    }
                    out.push_str(&format_lines(&pairs));
                    out
                }
            } else {
                let mut out = String::new();
                if !summary.trim().is_empty() {
                    out.push_str("[Ringkasan]\n");
                    out.push_str(summary.trim());
                    out.push_str("\n\n");
                }
                out.push_str(&format_lines(&pairs));
                out
            }
        } else {
            let full = self
                .session_detail(&id, 200, false)
                .unwrap_or_default();
            let mut fpairs: Vec<(String, String)> = Vec::new();
            for m in &full {
                let role = m.get("role").and_then(|x| x.as_str()).unwrap_or("User").to_string();
                let content = m.get("content").and_then(|x| x.as_str()).unwrap_or("").to_string();
                if !content.trim().is_empty() {
                    fpairs.push((role, content));
                }
            }
            format_lines(&fpairs)
        };
        let transcript = cap_transcript(&body);
        let chars = transcript.chars().count();
        let mut index_used = row
            .get("index")
            .and_then(|x| x.as_i64())
            .unwrap_or(index.unwrap_or(0));
        if index_used == 0 {
            if let Ok((all, _)) = self.list_sessions("", "", "", 0, 200) {
                for (i, r) in all.iter().enumerate() {
                    if r.get("id").and_then(|x| x.as_str()) == Some(id.as_str()) {
                        index_used = i as i64 + 1;
                        break;
                    }
                }
            }
        }
        Ok(json!({
            "ok": true,
            "index": index_used,
            "id": id,
            "name": name,
            "account_email": account_email,
            "updated_at": updated_at,
            "message_count": total_msgs,
            "summary": summary,
            "prd": if handoff { transcript.clone() } else { String::new() },
            "transcript": transcript,
            "chars": chars,
            "messages": pairs.len(),
            "token_estimate": (chars / 4).max(1),
        }))
    }

    /// Atomic rotate transaction: snapshot current account, record handoff,
    /// rehydrate summary + N tail messages for the target account (deduped).
    pub fn prepare_handoff(&mut self, input: &HandoffInput) -> Result<Value, String> {
        let now = now_iso();
        let src_msgs: Vec<(String, String)> = if !input.messages.is_empty() {
            input.messages.clone()
        } else {
            parse_transcript(&input.transcript)
        };
        // 1) persist source conversation snapshot
        let inserted_src = if !src_msgs.is_empty() {
            self.upsert_conversation(
                &input.from_account_id,
                &input.from_email,
                &input.uuid,
                &input.name,
                &input.updated_at,
                &input.transcript,
                &src_msgs,
                "handoff-source",
            )?
        } else {
            0
        };
        let summary = if src_msgs.is_empty() {
            String::new()
        } else {
            summarize_messages(&src_msgs)
        };
        let tail_n = if input.tail_n == 0 { HANDOFF_TAIL_MESSAGES } else { input.tail_n };
        let tail: Vec<(String, String)> = if src_msgs.len() > tail_n {
            src_msgs[src_msgs.len() - tail_n..].to_vec()
        } else {
            src_msgs.clone()
        };
        let tail_json = serde_json::to_string(&tail).unwrap_or_else(|_| "[]".into());
        let tail_chars: usize = tail.iter().map(|(_, c)| c.chars().count()).sum();
        let token_estimate = ((summary.chars().count() + tail_chars) / 4).max(1) as i64;

        let tx = self.conn.transaction().map_err(|e| e.to_string())?;
        let src_conv_id: Option<String> = tx
            .query_row(
                "SELECT id FROM conversations WHERE account_id=?1 ORDER BY updated_at DESC LIMIT 1",
                params![input.from_account_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if !summary.is_empty() || !tail.is_empty() {
            tx.execute(
                "INSERT INTO handoff_snapshots(from_account_id,to_account_id,conversation_id,summary,messages_json,token_estimate,created_at,applied)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,0)",
                params![
                    input.from_account_id,
                    input.to_account_id,
                    src_conv_id.unwrap_or_default(),
                    summary,
                    tail_json,
                    token_estimate,
                    now
                ],
            )
            .map_err(|e| e.to_string())?;
        }
        // 2) rehydrate target account (same hashes -> INSERT OR IGNORE dedupes)
        let target_conv = format!("{}:handoff", input.to_account_id);
        let existing_created: Option<String> = tx
            .query_row("SELECT created_at FROM conversations WHERE id=?1", params![target_conv], |r| r.get(0))
            .optional()
            .map_err(|e| e.to_string())?;
        if !summary.is_empty() || !tail.is_empty() {
            tx.execute(
                "INSERT INTO conversations(id,account_id,account_email,conversation_uuid,name,summary,updated_at,created_at,message_count,token_estimate,source)
                 VALUES(?1,?2,?3,'handoff',?4,?5,?6,?7,0,?8,'handoff-target')
                 ON CONFLICT(id) DO UPDATE SET summary=excluded.summary, updated_at=excluded.updated_at, account_email=excluded.account_email",
                params![
                    target_conv,
                    input.to_account_id,
                    input.to_email,
                    format!("Lanjutan dari {}", input.from_email),
                    summary,
                    now,
                    existing_created.unwrap_or_else(|| now.clone()),
                    token_estimate
                ],
            )
            .map_err(|e| e.to_string())?;
            for (i, (role, content)) in tail.iter().enumerate() {
                let h = msg_hash(role, content);
                tx.execute(
                    "INSERT OR IGNORE INTO messages(conversation_id,account_id,role,content,seq,hash,created_at)
                     VALUES(?1,?2,?3,?4,?5,?6,?7)",
                    params![target_conv, input.to_account_id, role, content, i as i64, h, now],
                )
                .map_err(|e| e.to_string())?;
            }
            let (cnt, chars): (i64, i64) = tx
                .query_row(
                    "SELECT COUNT(*), COALESCE(SUM(LENGTH(content)),0) FROM messages WHERE conversation_id=?1",
                    params![target_conv],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(|e| e.to_string())?;
            tx.execute(
                "UPDATE conversations SET message_count=?1, token_estimate=?2 WHERE id=?3",
                params![cnt, (chars / 4).max(1), target_conv],
            )
            .map_err(|e| e.to_string())?;
        }
        // read deduped tail actually stored for target account
        let mut hydrated_msgs: Vec<(String, String)> = Vec::new();
        {
            let mut stmt = tx
                .prepare("SELECT role, content FROM messages WHERE conversation_id=?1 ORDER BY seq ASC, id ASC LIMIT ?2")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![target_conv, tail_n as i64], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(|e| e.to_string())?;
            for row in rows {
                hydrated_msgs.push(row.map_err(|e| e.to_string())?);
            }
        }
        tx.commit().map_err(|e| e.to_string())?;

        let mut transcript = String::new();
        if !summary.is_empty() {
            transcript.push_str("[Ringkasan handoff]\n");
            transcript.push_str(&summary);
            transcript.push_str("\n\n");
        }
        if !hydrated_msgs.is_empty() {
            transcript.push_str(&format_lines(&hydrated_msgs));
        }
        let transcript = cap_transcript(&transcript);
        Ok(json!({
            "ok": true,
            "summary": summary,
            "transcript": transcript,
            "chars": transcript.chars().count(),
            "messages": hydrated_msgs.len(),
            "source_messages_inserted": inserted_src,
            "token_estimate": token_estimate,
            "from_email": input.from_email,
            "conversation_uuid": input.uuid,
            "name": input.name,
            "updated_at": input.updated_at,
        }))
    }

    pub fn bulk_context(&self, input: &BulkInput) -> Result<Value, String> {
        let mut parts: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut used_convs = 0usize;
        let mut used_msgs = 0usize;
        let max_msgs = if input.max_messages == 0 { 20 } else { input.max_messages.min(200) };
        for id in &input.ids {
            let conv: Option<(String, String, String, String, String)> = self
                .conn
                .query_row(
                    "SELECT account_email, name, summary, updated_at, message_count FROM conversations WHERE id=?1",
                    params![id],
                    |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                            r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                            r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                            r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                            r.get::<_, String>(4)?,
                        ))
                    },
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some((email, name, summary, updated, _cnt)) = conv else { continue };
            let mut block = String::new();
            let title = if name.trim().is_empty() { id.clone() } else { name.clone() };
            block.push_str(&format!("### {title} · {email} · {updated}\n"));
            let mut added_here = 0usize;
            if input.handoff {
                if !summary.trim().is_empty() {
                    block.push_str(&summary);
                    block.push_str("\n");
                    added_here += 1;
                }
            } else {
                let msgs = self.session_detail(id, max_msgs as i64, true)?;
                let mut lines: Vec<String> = Vec::new();
                for m in &msgs {
                    let role = m.get("role").and_then(|x| x.as_str()).unwrap_or("User");
                    let content = m.get("content").and_then(|x| x.as_str()).unwrap_or("");
                    let h = msg_hash(role, content);
                    if !seen.insert(h) {
                        continue;
                    }
                    let nm = match role.to_ascii_lowercase().as_str() {
                        "user" | "human" => "User",
                        "assistant" => "Assistant",
                        _ => role,
                    };
                    lines.push(format!("[{nm}]\n{}", content.trim()));
                    added_here += 1;
                    used_msgs += 1;
                }
                if !lines.is_empty() {
                    block.push_str(&lines.join("\n\n"));
                    block.push('\n');
                }
            }
            if added_here > 0 {
                parts.push(block);
                used_convs += 1;
            }
        }
        let transcript = cap_transcript(&parts.join("\n\n"));
        let chars = transcript.chars().count();
        Ok(json!({
            "ok": true,
            "transcript": transcript,
            "chars": chars,
            "conversations": used_convs,
            "messages": used_msgs,
            "token_estimate": (chars / 4).max(1),
            "summary": summarize_messages(&parse_transcript(&transcript)),
        }))
    }
}

pub fn memory_from_handoff(h: &Value) -> Option<Memory> {
    let transcript = h.get("transcript").and_then(|x| x.as_str()).unwrap_or("").to_string();
    if transcript.trim().is_empty() {
        return None;
    }
    let s = |k: &str| -> Option<String> {
        h.get(k).and_then(|x| x.as_str()).filter(|v| !v.is_empty()).map(|v| v.to_string())
    };
    Some(Memory {
        chars: transcript.chars().count(),
        transcript,
        saved_at: Some(now_iso()),
        from_email: s("from_email"),
        org_uuid: None,
        uuid: s("conversation_uuid"),
        name: s("name"),
        conversation_updated_at: s("updated_at"),
    })
}

pub fn profile_dir(root: &Path, account_id: &str) -> std::path::PathBuf {
    root.join("profiles").join(account_id)
}
