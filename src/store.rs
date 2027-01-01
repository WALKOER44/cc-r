use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn default_status() -> String {
    "ready".to_string()
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Account {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub added_at: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub cookies: BTreeMap<String, String>,
    #[serde(default)]
    pub account_uuid: String,
    #[serde(default)]
    pub org_uuid: String,
    #[serde(default = "default_status")]
    pub status: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_limited: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limited_at: Option<u64>,
    #[serde(default)]
    pub usage_5h: u64,
    #[serde(default)]
    pub usage_window: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_reset_at: Option<u64>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Settings {
    pub auto_rotate: bool,
    pub carry_chat: bool,
    pub memory: bool,
    #[serde(default = "default_uncensored")]
    pub uncensored: bool,
}

fn default_uncensored() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            auto_rotate: true,
            carry_chat: true,
            memory: true,
            uncensored: true,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Memory {
    #[serde(default)]
    pub transcript: String,
    #[serde(default)]
    pub chars: usize,
    #[serde(default)]
    pub saved_at: Option<String>,
    #[serde(default)]
    pub from_email: Option<String>,
    #[serde(default)]
    pub org_uuid: Option<String>,
    #[serde(default)]
    pub uuid: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub conversation_updated_at: Option<String>,
}

pub const MEMORY_MAX_CHARS: usize = 48000;

pub fn now_iso() -> String {
    let out = Command::new("date")
        .args(["+%Y-%m-%d %H:%M:%S"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    if out.is_empty() {
        "2026-01-01 00:00:00".to_string()
    } else {
        out
    }
}

pub fn now_epoch() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn iso_to_epoch(s: &str) -> Option<u64> {
    let out = Command::new("date")
        .args(["-d", s, "+%s"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).trim().parse::<u64>().ok()
}

pub fn rand_str(n: usize) -> String {
    use std::io::Read;
    let alphabet = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut buf = vec![0u8; n.max(1)];
    let ok = fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .is_ok();
    let mut out = String::new();
    for i in 0..n {
        let b = if ok {
            buf[i]
        } else {
            (i as u8).wrapping_mul(37).wrapping_add((n as u8).wrapping_mul(11))
        };
        out.push(alphabet[(b as usize) % alphabet.len()] as char);
    }
    out
}

pub fn rand_pick<'a>(items: &'a [&'a str]) -> &'a str {
    let bytes = fs::read("/dev/urandom").unwrap_or_default();
    let b = bytes.first().copied().unwrap_or(7) as usize;
    items[b % items.len()]
}

fn write_json<T: Serialize>(path: &Path, val: &T) -> Result<(), String> {
    let s = serde_json::to_string_pretty(val).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, s).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    Ok(())
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    let s = fs::read_to_string(path).ok()?;
    serde_json::from_str(&s).ok()
}

#[derive(Clone, Debug)]
pub struct Store {
    pub root: PathBuf,
}

impl Store {
    pub fn new(root: PathBuf) -> Self {
        Store { root }
    }

    fn accounts_path(&self) -> PathBuf {
        self.root.join("accounts.json")
    }
    fn settings_path(&self) -> PathBuf {
        self.root.join("settings.json")
    }
    fn memory_path(&self) -> PathBuf {
        self.root.join("memory.json")
    }
    fn last_chat_path(&self) -> PathBuf {
        self.root.join("last_chat.json")
    }

    pub fn load_accounts(&self) -> Vec<Account> {
        read_json::<Vec<Account>>(&self.accounts_path()).unwrap_or_default()
    }

    pub fn save_accounts(&self, accs: &[Account]) -> Result<(), String> {
        write_json(&self.accounts_path(), &accs)
    }

    pub fn load_settings(&self) -> Settings {
        read_json::<Settings>(&self.settings_path()).unwrap_or_default()
    }

    pub fn save_settings(&self, s: &Settings) -> Result<(), String> {
        write_json(&self.settings_path(), s)
    }

    pub fn load_memory(&self) -> Memory {
        read_json::<Memory>(&self.memory_path()).unwrap_or_default()
    }

    pub fn save_memory(&self, mut mem: Memory) -> Memory {
        mem.transcript = mem.transcript.trim().to_string();
        if mem.transcript.len() > MEMORY_MAX_CHARS {
            let mut cut = mem.transcript.len() - MEMORY_MAX_CHARS;
            while cut < mem.transcript.len() && !mem.transcript.is_char_boundary(cut) {
                cut += 1;
            }
            mem.transcript = format!(
                "...(older context truncated)...\n{}",
                &mem.transcript[cut..]
            );
        }
        mem.chars = mem.transcript.chars().count();
        mem.saved_at = Some(now_iso());
        let _ = write_json(&self.memory_path(), &mem);
        mem
    }

    pub fn save_last_chat(&self, transcript: &str, meta: &Memory) {
        let mut v = serde_json::to_value(meta).unwrap_or(serde_json::json!({}));
        if let Some(o) = v.as_object_mut() {
            o.insert("transcript".into(), serde_json::Value::String(transcript.to_string()));
        }
        let _ = write_json(&self.last_chat_path(), &v);
    }
}
