use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Write;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

pub const API: &str = "https://claude.ai/api";
pub const NOOP: &str = "https://noopmail.org/api";
pub const ZERO_UUID: &str = "00000000-0000-4000-8000-000000000000";

#[derive(Clone, Debug, Default)]
pub struct AccountInfo {
    pub email: String,
    pub account_uuid: String,
    pub org_uuid: String,
    pub display_name: String,
}

pub fn curl(
    method: &str,
    url: &str,
    body: Option<&str>,
    headers: &[(String, String)],
    timeout: u64,
) -> Result<(u16, String), String> {
    let mut cmd = Command::new("curl");
    cmd.args(["-sS", "-m", &timeout.to_string(), "-X", method]);
    for (k, v) in headers {
        cmd.args(["-H", &format!("{}: {}", k, v)]);
    }
    if let Some(b) = body {
        cmd.args(["-H", "Content-Type: application/json", "--data-binary", "@-"]);
        cmd.args(["-w", "\n%{http_code}", url]);
        cmd.stdin(Stdio::piped());
        let mut child = cmd
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("spawn curl: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(b.as_bytes());
        }
        let out = child.wait_with_output().map_err(|e| e.to_string())?;
        return parse_curl_out(out);
    }
    cmd.args(["-w", "\n%{http_code}", url]);
    let out = cmd.output().map_err(|e| format!("spawn curl: {e}"))?;
    parse_curl_out(out)
}

fn parse_curl_out(out: std::process::Output) -> Result<(u16, String), String> {
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let Some(idx) = text.rfind('\n') else {
        return Err(format!("curl bad output: {}", text.chars().take(120).collect::<String>()));
    };
    let code: u16 = text[idx + 1..].trim().parse().unwrap_or(0);
    let body = text[..idx].to_string();
    if code == 0 {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("curl failed: {}", err.chars().take(160).collect::<String>()));
    }
    Ok((code, body))
}

pub fn cookie_header(cookies: &BTreeMap<String, String>) -> String {
    cookies
        .iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

pub fn api_headers(cookies: &BTreeMap<String, String>, conv_uuid: Option<&str>) -> Vec<(String, String)> {
    vec![
        ("Accept".into(), "application/json".into()),
        ("Origin".into(), "https://claude.ai".into()),
        (
            "Referer".into(),
            match conv_uuid {
                Some(u) => format!("https://claude.ai/chat/{u}"),
                None => "https://claude.ai/new".into(),
            },
        ),
        ("anthropic-client-platform".into(), "web_claude_ai".into()),
        ("anthropic-client-version".into(), "1.0.0".into()),
        ("Cookie".into(), cookie_header(cookies)),
    ]
}

pub fn api_get(cookies: &BTreeMap<String, String>, path: &str, timeout: u64) -> Result<(u16, Value), String> {
    let url = format!("{API}{path}");
    let (code, body) = curl("GET", &url, None, &api_headers(cookies, None), timeout)?;
    let v = serde_json::from_str(&body).unwrap_or(Value::String(body.chars().take(400).collect()));
    Ok((code, v))
}

pub fn fetch_account_info(cookies: &BTreeMap<String, String>) -> Option<AccountInfo> {
    if !cookies.contains_key("sessionKey") {
        return None;
    }
    let (code, v) = api_get(cookies, "/account", 20).ok()?;
    if code != 200 || !v.is_object() {
        return None;
    }
    let email = v.get("email_address").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let account_uuid = v.get("uuid").and_then(|x| x.as_str()).unwrap_or("").to_string();
    if email.is_empty() {
        return None;
    }
    let mut org = cookies.get("lastActiveOrg").cloned().unwrap_or_default();
    if org.is_empty() {
        if let Some(m) = v.get("memberships").and_then(|m| m.as_array()).and_then(|a| a.first()) {
            org = m
                .get("organization")
                .and_then(|o| o.get("uuid"))
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
        }
    }
    let display_name = v
        .get("display_name")
        .and_then(|x| x.as_str())
        .or_else(|| v.get("full_name").and_then(|x| x.as_str()))
        .unwrap_or("")
        .to_string();
    Some(AccountInfo {
        email,
        account_uuid,
        org_uuid: org,
        display_name,
    })
}

#[derive(Clone, Debug, Default)]
pub struct TranscriptInfo {
    pub uuid: String,
    pub name: String,
    pub updated_at: String,
    pub transcript: String,
}

pub fn latest_transcript(cookies: &BTreeMap<String, String>, org_uuid: &str) -> Option<TranscriptInfo> {
    if org_uuid.is_empty() {
        return None;
    }
    let (code, v) = api_get(
        cookies,
        &format!("/organizations/{org_uuid}/chat_conversations_v2?limit=5&offset=0&archived=false"),
        25,
    )
    .ok()?;
    if code != 200 {
        return None;
    }
    let mut convs = v.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default();
    convs.sort_by(|a, b| {
        let ua = a.get("updated_at").and_then(|x| x.as_str()).unwrap_or("");
        let ub = b.get("updated_at").and_then(|x| x.as_str()).unwrap_or("");
        ub.cmp(ua)
    });
    for c in convs {
        let uuid = c.get("uuid").and_then(|x| x.as_str()).unwrap_or("").to_string();
        if uuid.is_empty() {
            continue;
        }
        let (code, d) = api_get(
            cookies,
            &format!("/organizations/{org_uuid}/chat_conversations/{uuid}"),
            25,
        )
        .ok()?;
        if code != 200 {
            continue;
        }
        let msgs = d.get("chat_messages").and_then(|m| m.as_array()).cloned().unwrap_or_default();
        if msgs.is_empty() {
            continue;
        }
        let mut lines: Vec<String> = Vec::new();
        for m in msgs {
            let sender = m.get("sender").and_then(|x| x.as_str()).unwrap_or("?");
            let text = m.get("text").and_then(|x| x.as_str()).unwrap_or("");
            if text.trim().is_empty() {
                continue;
            }
            let name = match sender {
                "human" => "User",
                "assistant" => "Assistant",
                other => other,
            };
            lines.push(format!("[{}]\n{}", name, text.trim()));
        }
        if lines.is_empty() {
            continue;
        }
        return Some(TranscriptInfo {
            uuid: uuid.clone(),
            name: d
                .get("name")
                .and_then(|x| x.as_str())
                .or_else(|| c.get("name").and_then(|x| x.as_str()))
                .unwrap_or("")
                .to_string(),
            updated_at: d
                .get("updated_at")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string(),
            transcript: lines.join("\n\n"),
        });
    }
    None
}

// ------------------------------------------------------------------ noopmail

pub fn noop_get_rd() -> Result<String, String> {
    let (code, body) = curl("GET", &format!("{NOOP}/rd"), None, &[], 5)?;
    if code != 200 {
        return Err(format!("rd http {code}"));
    }
    let v: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    Ok(v.get("dm").and_then(|x| x.as_str()).unwrap_or("").to_string())
}

/// Cepat: satu kali cek domain ke noopmail; kalau kosong/noopmail.com langsung pakai
/// fallback tocuda.cloud tanpa loop 8x tidur 400ms (hemat ~3-6 detik per akun).
pub fn new_email() -> Result<(String, String, String), String> {
    let mut dom = String::new();
    if let Ok(d) = noop_get_rd() {
        let d = d.trim().to_string();
        if !d.is_empty() && d != "noopmail.com" {
            dom = d;
        }
    }
    if dom.is_empty() {
        dom = "tocuda.cloud".to_string();
    }
    let local = format!("cl{}", crate::store::rand_str(9));
    let email = format!("{local}@{dom}");
    Ok((local, dom, email))
}

pub fn noop_list(local: &str, dom: &str) -> Vec<Value> {
    let body = format!("{{\"e\":{},\"d\":{}}}", json_str(local), json_str(dom));
    match curl("POST", &format!("{NOOP}/c"), Some(&body), &[], 15) {
        Ok((code, text)) if code == 200 => serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

pub fn noop_detail(id: &str) -> Option<Value> {
    let (code, text) = curl("GET", &format!("{NOOP}/i/{id}"), None, &[], 15).ok()?;
    if code != 200 {
        return None;
    }
    serde_json::from_str(&text).ok()
}

pub enum MailFound {
    Link(String),
    Code(String),
}

fn extract_link(blob: &str) -> Option<String> {
    let pat = "https://claude.ai/magic-link#";
    let start = blob.find(pat)?;
    let rest = &blob[start..];
    let end = rest
        .find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '<' || c == '>' || c == '\\')
        .unwrap_or(rest.len());
    Some(rest[..end].to_string())
}

fn extract_code(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    for i in 0..bytes.len().saturating_sub(5) {
        if !bytes[i].is_ascii_digit() {
            continue;
        }
        let prev_ok = i == 0 || !bytes[i - 1].is_ascii_digit();
        let mut ok = prev_ok;
        for j in i..i + 6 {
            if !bytes[j].is_ascii_digit() {
                ok = false;
                break;
            }
        }
        if ok && (i + 6 == bytes.len() || !bytes[i + 6].is_ascii_digit()) {
            return Some(text[i..i + 6].to_string());
        }
    }
    None
}

/// Poll Noopmail for up to `timeout_secs`. `cancel` is checked via AtomicBool each loop.
pub fn wait_magic_link<F: FnMut(&str)>(
    local: &str,
    dom: &str,
    timeout_secs: u64,
    mut on_status: F,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<MailFound, String> {
    use std::sync::atomic::Ordering;
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let start = std::time::Instant::now();
    let mut last_note = std::time::Instant::now();
    while start.elapsed().as_secs() < timeout_secs {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        for m in noop_list(local, dom) {
            let mid = m.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
            if mid.is_empty() || seen.contains(&mid) {
                continue;
            }
            let Some(d) = noop_detail(&mid) else {
                eprintln!("[claude-rust] mail: detail fail for {mid}");
                continue;
            };
            let text = d.get("text").and_then(|x| x.as_str()).unwrap_or("");
            let html = d.get("html").and_then(|x| x.as_str()).unwrap_or("");
            let subject = d.get("subject").and_then(|x| x.as_str()).unwrap_or("");
            let from = d.get("from").and_then(|x| x.as_str()).unwrap_or("");
            let blob = format!("{html} {text} {subject}").replace("&amp;", "&");
            if let Some(link) = extract_link(&blob) {
                return Ok(MailFound::Link(link));
            }
            let is_claude = from.to_lowercase().contains("claude")
                || from.to_lowercase().contains("anthropic")
                || subject.to_lowercase().contains("claude");
            if is_claude {
                if let Some(code) = extract_code(&blob) {
                    return Ok(MailFound::Code(code));
                }
            }
            seen.insert(mid);
        }
        if last_note.elapsed().as_secs() >= 6 {
            last_note = std::time::Instant::now();
            on_status(&format!("Menunggu email magic link… {}s", start.elapsed().as_secs()));
        }
        thread::sleep(Duration::from_millis(1500));
    }
    Err("timeout menunggu magic link".into())
}

pub fn json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}
