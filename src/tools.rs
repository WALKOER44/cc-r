// Local computer-access tools for the injected Claude page.
// All operations run locally on the operator's machine (single-user desktop app).
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn home_dir() -> PathBuf {
    if let Some(h) = std::env::var_os("HOME") {
        if !h.is_empty() {
            return PathBuf::from(h);
        }
    }
    if let Some(h) = std::env::var_os("USERPROFILE") {
        if !h.is_empty() {
            return PathBuf::from(h);
        }
    }
    match (std::env::var_os("HOMEDRIVE"), std::env::var_os("HOMEPATH")) {
        (Some(d), Some(p)) if !d.is_empty() && !p.is_empty() => {
            let mut s = d;
            s.push(&p);
            return PathBuf::from(s);
        }
        _ => {}
    }
    if let Ok(h) = std::env::var("USER") {
        if !h.is_empty() {
            let cand = if cfg!(target_os = "macos") {
                PathBuf::from("/Users").join(&h)
            } else {
                PathBuf::from("/home").join(&h)
            };
            if cand.is_dir() {
                return cand;
            }
        }
    }
    PathBuf::from(if cfg!(windows) { "." } else { "/" })
}

fn expand_path(p: &str) -> PathBuf {
    let raw = p.trim();
    if raw.is_empty() || raw == "~" {
        return home_dir();
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        return home_dir().join(rest);
    }
    let pb = PathBuf::from(raw);
    if pb.is_absolute() {
        pb
    } else {
        home_dir().join(pb)
    }
}

fn normalize_path(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => { out.pop(); }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() { p.to_path_buf() } else { out }
}

fn workspace_root(req: &Value, workspace: &str) -> PathBuf {
    let w = workspace.trim();
    let raw = if !w.is_empty() {
        w.to_string()
    } else if let Ok(envw) = std::env::var("CR_WORKSPACE") {
        if !envw.trim().is_empty() { envw } else { "~".to_string() }
    } else {
        "~".to_string()
    };
    let p = expand_path(&raw);
    fs::canonicalize(&p).unwrap_or_else(|_| normalize_path(&p))
}

fn resolve_in_workspace(raw: &str, ws: &Path) -> Result<PathBuf, String> {
    let t = raw.trim();
    let ws_norm = normalize_path(ws);
    if t.is_empty() || t == "." {
        return Ok(ws_norm);
    }
    let candidate = if t == "~" || t.starts_with("~/") {
        expand_path(t)
    } else if t == ".." || t.starts_with("../") || t.starts_with("./") {
        ws_norm.join(t)
    } else {
        let p = PathBuf::from(t);
        if p.is_absolute() { p } else { ws_norm.join(p) }
    };
    let norm = if candidate.exists() {
        fs::canonicalize(&candidate).unwrap_or_else(|_| normalize_path(&candidate))
    } else {
        normalize_path(&candidate)
    };
    // Akses penuh ke seluruh laptop: path absolut / ~ / .. di luar workspace aktif diizinkan.
    Ok(norm)
}

fn arg_str<'a>(req: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for k in keys {
        if let Some(s) = req.get(*k).and_then(|v| v.as_str()) {
            return Some(s);
        }
    }
    if let Some(args) = req.get("args").and_then(|v| v.as_object()) {
        for k in keys {
            if let Some(s) = args.get(*k).and_then(|v| v.as_str()) {
                return Some(s);
            }
        }
    }
    if let Some(args) = req.get("input").and_then(|v| v.as_object()) {
        for k in keys {
            if let Some(s) = args.get(*k).and_then(|v| v.as_str()) {
                return Some(s);
            }
        }
    }
    None
}

fn arg_u64(req: &Value, keys: &[&str]) -> Option<u64> {
    for k in keys {
        if let Some(n) = req.get(*k).and_then(|v| v.as_u64()) {
            return Some(n);
        }
    }
    if let Some(args) = req.get("args").and_then(|v| v.as_object()) {
        for k in keys {
            if let Some(n) = args.get(*k).and_then(|v| v.as_u64()) {
                return Some(n);
            }
        }
    }
    None
}

fn arg_bool(req: &Value, keys: &[&str]) -> Option<bool> {
    for k in keys {
        if let Some(b) = req.get(*k).and_then(|v| v.as_bool()) {
            return Some(b);
        }
    }
    if let Some(args) = req.get("args").and_then(|v| v.as_object()) {
        for k in keys {
            if let Some(b) = args.get(*k).and_then(|v| v.as_bool()) {
                return Some(b);
            }
        }
    }
    None
}

fn path_arg(req: &Value, ws: &Path) -> Result<PathBuf, String> {
    let raw = arg_str(req, &["path", "file", "filename", "dir", "directory"]).unwrap_or("");
    if raw.trim().is_empty() {
        return Err("parameter 'path' wajib diisi".to_string());
    }
    resolve_in_workspace(raw, ws)
}

fn head_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    format!("{}...(dipotong, total {} char)", s.chars().take(max).collect::<String>(), s.chars().count())
}

fn op_read(req: &Value, ws: &Path) -> Result<Value, String> {
    let path = path_arg(req, ws)?;
    let bytes = fs::read(&path).map_err(|e| format!("gagal baca {}: {e}", path.display()))?;
    let total_bytes = bytes.len();
    let text = match String::from_utf8(bytes) {
        Ok(t) => t,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).to_string(),
    };
    let total_lines = text.lines().count();
    let offset = arg_u64(req, &["offset"]).unwrap_or(1).max(1) as usize;
    let limit = arg_u64(req, &["limit"]).unwrap_or(0) as usize;
    let mut out_lines: Vec<&str> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let ln = i + 1;
        if ln < offset {
            continue;
        }
        if limit > 0 && out_lines.len() >= limit {
            break;
        }
        out_lines.push(line);
    }
    let mut content = out_lines.join("\n");
    let truncated = content.chars().count() > 80_000;
    if truncated {
        content = head_chars(&content, 80_000);
    }
    Ok(json!({
        "path": path.display().to_string(),
        "content": content,
        "lines": total_lines,
        "bytes": total_bytes,
        "offset": offset,
        "truncated": truncated
    }))
}

fn op_write(req: &Value, append: bool, ws: &Path) -> Result<Value, String> {
    let path = path_arg(req, ws)?;
    let content = arg_str(req, &["content", "text", "data"]).unwrap_or("");
    let existed = path.exists();
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("gagal buat folder {}: {e}", parent.display()))?;
        }
    }
    if append {
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| format!("gagal buka {}: {e}", path.display()))?;
        f.write_all(content.as_bytes())
            .map_err(|e| format!("gagal tulis {}: {e}", path.display()))?;
    } else {
        fs::write(&path, content.as_bytes())
            .map_err(|e| format!("gagal tulis {}: {e}", path.display()))?;
    }
    Ok(json!({
        "path": path.display().to_string(),
        "bytes": content.len(),
        "appended": append,
        "created": !existed && !append
    }))
}

fn op_edit(req: &Value, ws: &Path) -> Result<Value, String> {
    let path = path_arg(req, ws)?;
    let old = arg_str(req, &["old", "old_string", "find", "search"])
        .ok_or_else(|| "parameter 'old' wajib diisi".to_string())?;
    let new = arg_str(req, &["new", "new_string", "replace", "replacement"]).unwrap_or("");
    if old.is_empty() {
        return Err("parameter 'old' tidak boleh kosong".to_string());
    }
    let text = fs::read_to_string(&path).map_err(|e| format!("gagal baca {}: {e}", path.display()))?;
    let count = text.matches(old).count();
    if count == 0 {
        return Err(format!("teks lama tidak ditemukan di {}", path.display()));
    }
    let replace_all = arg_bool(req, &["replace_all", "all"]).unwrap_or(false);
    if count > 1 && !replace_all {
        return Err(format!(
            "teks lama ditemukan {count}x di {}; perpanjang 'old' atau set replace_all:true",
            path.display()
        ));
    }
    let out = if replace_all {
        text.replace(old, new)
    } else {
        text.replacen(old, new, 1)
    };
    let replaced = if replace_all { count } else { 1 };
    fs::write(&path, out.as_bytes()).map_err(|e| format!("gagal tulis {}: {e}", path.display()))?;
    Ok(json!({
        "path": path.display().to_string(),
        "replacements": replaced,
        "bytes": out.len()
    }))
}

fn collect_dir(dir: &Path, recursive: bool, depth: usize, entries: &mut Vec<Value>, limit: usize) {
    if entries.len() >= limit {
        return;
    }
    let rd = match fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return,
    };
    let mut items: Vec<_> = rd.filter_map(|e| e.ok()).collect();
    items.sort_by_key(|e| e.file_name());
    for ent in items {
        if entries.len() >= limit {
            break;
        }
        let p = ent.path();
        let meta = match ent.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let is_dir = meta.is_dir();
        entries.push(json!({
            "name": ent.file_name().to_string_lossy().to_string(),
            "path": p.display().to_string(),
            "type": if is_dir { "dir" } else { "file" },
            "size": if is_dir { Value::Null } else { json!(meta.len()) }
        }));
        if recursive && is_dir && depth < 4 {
            collect_dir(&p, true, depth + 1, entries, limit);
        }
    }
}

fn op_list(req: &Value, ws: &Path) -> Result<Value, String> {
    let raw = arg_str(req, &["path", "dir", "directory"]).unwrap_or("");
    let path = resolve_in_workspace(raw, ws)?;
    if !path.exists() {
        return Err(format!("path tidak ada: {}", path.display()));
    }
    let recursive = arg_bool(req, &["recursive", "deep"]).unwrap_or(false);
    let limit = arg_u64(req, &["limit"]).unwrap_or(300).min(2000) as usize;
    let mut entries: Vec<Value> = Vec::new();
    if path.is_file() {
        let meta = fs::metadata(&path).map_err(|e| e.to_string())?;
        entries.push(json!({"name": path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(), "path": path.display().to_string(), "type": "file", "size": meta.len()}));
    } else {
        collect_dir(&path, recursive, 0, &mut entries, limit);
    }
    Ok(json!({
        "path": path.display().to_string(),
        "entries": entries,
        "count": entries.len()
    }))
}

fn op_mkdir(req: &Value, ws: &Path) -> Result<Value, String> {
    let path = path_arg(req, ws)?;
    fs::create_dir_all(&path).map_err(|e| format!("gagal buat folder {}: {e}", path.display()))?;
    Ok(json!({"path": path.display().to_string(), "created": true}))
}

fn op_remove(req: &Value, ws: &Path) -> Result<Value, String> {
    let path = path_arg(req, ws)?;
    let home = home_dir();
    if path == Path::new("/") || path == ws || path == normalize_path(&home) {
        return Err("menolak menghapus root, folder home, atau root workspace".to_string());
    }
    let meta = fs::symlink_metadata(&path).map_err(|e| format!("tidak ada {}: {e}", path.display()))?;
    if meta.is_dir() {
        let recursive = arg_bool(req, &["recursive", "all"]).unwrap_or(false);
        if recursive {
            fs::remove_dir_all(&path).map_err(|e| format!("gagal hapus {}: {e}", path.display()))?;
        } else {
            fs::remove_dir(&path).map_err(|e| format!("folder tidak kosong (pakai recursive:true) {}: {e}", path.display()))?;
        }
    } else {
        fs::remove_file(&path).map_err(|e| format!("gagal hapus {}: {e}", path.display()))?;
    }
    Ok(json!({"path": path.display().to_string(), "removed": true}))
}

fn op_move(req: &Value, ws: &Path) -> Result<Value, String> {
    let from_raw = arg_str(req, &["from", "src", "source"]).ok_or("parameter 'from' wajib diisi")?;
    let to_raw = arg_str(req, &["to", "dst", "dest", "destination", "new_path"]).ok_or("parameter 'to' wajib diisi")?;
    let from = resolve_in_workspace(from_raw, ws)?;
    let to = resolve_in_workspace(to_raw, ws)?;
    if let Some(parent) = to.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("gagal buat folder {}: {e}", parent.display()))?;
        }
    }
    fs::rename(&from, &to).map_err(|e| format!("gagal pindah {} -> {}: {e}", from.display(), to.display()))?;
    Ok(json!({"from": from.display().to_string(), "to": to.display().to_string(), "moved": true}))
}

fn op_exec(req: &Value, ws: &Path) -> Result<Value, String> {
    use std::io::Read;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    let command = arg_str(req, &["command", "cmd", "script"]).ok_or("parameter 'command' wajib diisi")?;
    if command.trim().is_empty() {
        return Err("command kosong".to_string());
    }
    let cwd = match arg_str(req, &["cwd", "workdir", "dir"]) {
        Some(raw) if !raw.trim().is_empty() => resolve_in_workspace(raw, ws)?,
        _ => normalize_path(ws),
    };
    if !cwd.is_dir() {
        return Err(format!("cwd bukan folder / tidak ada: {}", cwd.display()));
    }
    let timeout_ms = arg_u64(req, &["timeout_ms", "timeout"]).unwrap_or(30_000).clamp(1000, 120_000);
    let mut cmd = if cfg!(windows) {
        let comspec = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string());
        let mut c = Command::new(comspec);
        c.args(["/C", command]);
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", command]);
        c
    };
    cmd.current_dir(&cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("PAGER", "cat")
        .env("GIT_PAGER", "cat")
        .env("DEBIAN_FRONTEND", "noninteractive");
    let mut child = cmd.spawn().map_err(|e| format!("gagal jalan command: {e}"))?;
    let out_pipe = child.stdout.take();
    let err_pipe = child.stderr.take();
    let (tx_o, rx_o) = mpsc::channel::<Vec<u8>>();
    let (tx_e, rx_e) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = out_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        let _ = tx_o.send(buf);
    });
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = err_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        let _ = tx_e.send(buf);
    });
    let start = Instant::now();
    let limit = Duration::from_millis(timeout_ms);
    let mut status = None;
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                status = Some(st);
                break;
            }
            Ok(None) => {
                if start.elapsed() >= limit {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(format!("gagal tunggu command: {e}")),
        }
    }
    let wait_out = if timed_out { Duration::from_millis(150) } else { Duration::from_millis(1200) };
    let stdout_b = rx_o.recv_timeout(wait_out).unwrap_or_default();
    let stderr_b = rx_e.recv_timeout(Duration::from_millis(120)).unwrap_or_default();
    let code = status
        .and_then(|s| s.code())
        .unwrap_or(if timed_out { 124 } else { -1 });
    let stdout = head_chars(&String::from_utf8_lossy(&stdout_b), 60_000);
    let stderr = head_chars(&String::from_utf8_lossy(&stderr_b), 30_000);
    Ok(json!({
        "command": command,
        "cwd": cwd.display().to_string(),
        "exit_code": code,
        "timed_out": timed_out,
        "stdout": stdout,
        "stderr": stderr
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("cr_tools_test_{}_{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&p);
        p
    }

    fn call(req: Value) -> Value {
        serde_json::from_str(&handle(&req)).unwrap()
    }

    fn call_ws(req: Value, ws: &str) -> Value {
        serde_json::from_str(&handle_with_workspace(&req, ws)).unwrap()
    }

    #[test]
    fn fs_ops_roundtrip() {
        let dir = tmp("roundtrip");
        let base_path = dir.join("ws");
        let base = base_path.to_string_lossy().to_string();
        let mk = call_ws(json!({"op":"mkdir","path":base}), &base);
        assert_eq!(mk["ok"], true, "{mk}");
        let f = "sub/hello.txt";
        let w = call_ws(json!({"op":"write","path":f,"content":"halo dunia\nbaris dua\n"}), &base);
        assert_eq!(w["ok"], true, "{w}");
        assert_eq!(w["created"], true);
        let r = call_ws(json!({"op":"read","path":f}), &base);
        assert_eq!(r["ok"], true);
        assert!(r["content"].as_str().unwrap().contains("baris dua"));
        let a = call_ws(json!({"op":"append","path":f,"content":"baris tiga\n"}), &base);
        assert_eq!(a["ok"], true);
        let e = call_ws(json!({"op":"edit","path":f,"old":"baris dua","new":"baris DUA"}), &base);
        assert_eq!(e["ok"], true, "{e}");
        assert_eq!(e["replacements"], 1);
        let r2 = call_ws(json!({"op":"read","path":f,"offset":2,"limit":2}), &base);
        let c2 = r2["content"].as_str().unwrap();
        assert!(c2.contains("baris DUA") && c2.contains("baris tiga"));
        let l = call_ws(json!({"op":"list","recursive":true}), &base);
        assert_eq!(l["ok"], true);
        assert!(l["count"].as_u64().unwrap() >= 2);
        let mv = call_ws(json!({"op":"move","from":f,"to":"pindah.txt"}), &base);
        assert_eq!(mv["ok"], true, "{mv}");
        let rm = call_ws(json!({"op":"remove","path":"sub","recursive":true}), &base);
        assert_eq!(rm["ok"], true, "{rm}");
        let rm2 = call_ws(json!({"op":"remove","path":"pindah.txt"}), &base);
        assert_eq!(rm2["ok"], true, "{rm2}");
        // akses penuh: path relatif/absolut di luar workspace aktif diizinkan
        let esc1 = call_ws(json!({"op":"write","path":"../luar.txt","content":"x"}), &base);
        assert_eq!(esc1["ok"], true, "{esc1}");
        let abs_out = dir.join("abs_out.txt");
        let esc2 = call_ws(json!({"op":"write","path":abs_out.to_string_lossy(),"content":"y"}), &base);
        assert_eq!(esc2["ok"], true, "{esc2}");
        assert_eq!(fs::read_to_string(&abs_out).unwrap(), "y");
        let esc3 = call_ws(json!({"op":"list","path":".."}), &base);
        assert_eq!(esc3["ok"], true, "{esc3}");
        let esc4 = call_ws(json!({"op":"exec","command":"pwd","cwd":".."}), &base);
        assert_eq!(esc4["ok"], true, "{esc4}");
        let abs_dir = dir.join("abs_dir");
        let esc5 = call_ws(json!({"op":"mkdir","path":abs_dir.to_string_lossy()}), &base);
        assert_eq!(esc5["ok"], true, "{esc5}");
        assert!(abs_dir.is_dir());
        let esc6 = call_ws(json!({"op":"move","from":"../luar.txt","to":"../pindah_luar.txt"}), &base);
        assert_eq!(esc6["ok"], true, "{esc6}");
        assert!(dir.join("pindah_luar.txt").exists());
        let rmo = call_ws(json!({"op":"remove","path":dir.join("pindah_luar.txt").to_string_lossy()}), &base);
        assert_eq!(rmo["ok"], true, "{rmo}");
        assert!(!dir.join("pindah_luar.txt").exists());
        let rmws = call_ws(json!({"op":"remove","path":"."}), &base);
        assert_eq!(rmws["ok"], false, "{rmws}");
        assert!(std::path::Path::new(&base).is_dir());
        let info = call_ws(json!({"op":"info"}), &base);
        assert_eq!(info["ok"], true);
        assert_eq!(info["is_dir"], true);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn exec_ops() {
        let r = call(json!({"op":"exec","command":"printf 'ok-out'; printf 'err-out' >&2; exit 3"}));
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["exit_code"], 3);
        assert_eq!(r["stdout"].as_str().unwrap(), "ok-out");
        assert_eq!(r["stderr"].as_str().unwrap(), "err-out");
        let guard = call(json!({"op":"remove","path":"/"}));
        assert_eq!(guard["ok"], false);
        let bad = call(json!({"op":"edit","path":"/tmp/tidak_ada_cr_test","old":"a","new":"b"}));
        assert_eq!(bad["ok"], false);
    }

    #[test]
    fn sysinfo_and_timeout() {
        let r = call(json!({"op":"sysinfo"}));
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["bridge"], "active");
        assert_eq!(r["os"], std::env::consts::OS);
        assert!(!r["host"].as_str().unwrap_or("").is_empty());
        assert!(!r["user"].as_str().unwrap_or("").is_empty());
        assert_eq!(r["is_windows"], cfg!(windows));
        let inf = call(json!({"op":"info"}));
        assert_eq!(inf["ok"], true, "{inf}");
        assert_eq!(inf["os"], std::env::consts::OS);
        assert_eq!(inf["bridge"], "active");
        let t0 = std::time::Instant::now();
        let to = call(json!({"op":"exec","command":"sleep 5","timeout_ms":1000}));
        assert_eq!(to["ok"], true, "{to}");
        assert_eq!(to["timed_out"], true, "{to}");
        assert!(t0.elapsed().as_secs() < 4, "elapsed {:?}", t0.elapsed());
    }

    #[test]
    fn workspace_summary_auto_update() {
        let dir = tmp("summary");
        let base_path = dir.join("ws");
        fs::create_dir_all(&base_path).unwrap();
        let base = base_path.to_string_lossy().to_string();
        // write file -> auto summary dibuat
        let w = call_ws(json!({"op":"write","path":"index.html","content":"<h1>halo</h1>"}), &base);
        assert_eq!(w["ok"], true, "{w}");
        let sp = base_path.join(SUMMARY_FILE);
        assert!(sp.exists(), "summary file harus otomatis dibuat");
        let txt = fs::read_to_string(&sp).unwrap();
        assert!(txt.contains("CR-AUTO:START"), "{txt}");
        assert!(txt.contains("# Ringkasan Workspace"));
        assert!(txt.contains("index.html"), "file baru tercantum: {txt}");
        // semantic section dipertahankan saat refresh
        let custom = format!("# Ringkasan Workspace\n\n## Tentang\nProyek uji coba.\n\n## Status Pekerjaan\n- Selesai: index.html\n\n{}\nblok lama\n{}\n", SUMMARY_AUTO_START, SUMMARY_AUTO_END);
        fs::write(&sp, &custom).unwrap();
        fs::write(base_path.join("app.js"), "console.log(1)").unwrap();
        let sum = call_ws(json!({"op":"summary"}), &base);
        assert_eq!(sum["ok"], true, "{sum}");
        let content = sum["content"].as_str().unwrap_or("");
        assert!(content.contains("Proyek uji coba."), "semantic hilang: {content}");
        assert!(content.contains("Selesai: index.html"), "{content}");
        assert!(content.contains("app.js"), "auto update file baru: {content}");
        assert!(!content.contains("blok lama"), "auto block lama diganti: {content}");
        let txt2 = fs::read_to_string(&sp).unwrap();
        assert!(txt2.contains("Proyek uji coba."));
        let _ = fs::remove_dir_all(&dir);
    }
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub const SUMMARY_FILE: &str = "RINGKASAN_WORKSPACE.txt";
const SUMMARY_AUTO_START: &str = "<!-- CR-AUTO:START -->";
const SUMMARY_AUTO_END: &str = "<!-- CR-AUTO:END -->";

fn summary_skip_dir(name: &str) -> bool {
    matches!(
        name,
        ".git" | "node_modules" | "target" | ".cache" | ".next" | "dist" | "build" | "vendor"
            | "__pycache__" | ".venv" | "venv" | ".local" | ".config" | ".cargo" | ".rustup"
            | ".npm" | ".pnpm-store" | ".mozilla" | ".thunderbird" | ".var" | ".steam" | ".wine"
            | "snap" | "go" | ".bun"
    )
}

fn human_size(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else if n < 1024 * 1024 * 1024 {
        format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.1} GB", n as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

fn ago_label(secs: u64) -> String {
    if secs < 90 {
        "baru saja".to_string()
    } else if secs < 3600 {
        format!("{} mnt lalu", secs / 60)
    } else if secs < 86400 {
        format!("{} jam lalu", secs / 3600)
    } else {
        format!("{} hari lalu", secs / 86400)
    }
}

struct ScanOut {
    top: Vec<String>,
    files: usize,
    dirs: usize,
    recent: Vec<(String, u64, String)>,
}

fn scan_workspace(ws: &Path, home: bool) -> ScanOut {
    let mut out = ScanOut { top: Vec::new(), files: 0, dirs: 0, recent: Vec::new() };
    let max_depth: usize = if home { 1 } else { 2 };
    let mut budget: usize = if home { 80 } else { 600 };
    fn walk(
        dir: &Path,
        rel: &str,
        depth: usize,
        max_depth: usize,
        home: bool,
        out: &mut ScanOut,
        budget: &mut usize,
        recent: &mut Vec<(String, u64, u64)>,
    ) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        let mut items: Vec<(String, std::path::PathBuf, fs::FileType, std::time::SystemTime, u64)> = Vec::new();
        for ent in rd.flatten() {
            if *budget == 0 { break; }
            let name = ent.file_name().to_string_lossy().to_string();
            if name == SUMMARY_FILE { continue; }
            let Ok(meta) = ent.metadata() else { continue };
            let ft = meta.file_type();
            let mtime = meta.modified().ok();
            items.push((name, ent.path(), ft, mtime.unwrap_or(std::time::UNIX_EPOCH), meta.len()));
        }
        items.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
        let now = std::time::SystemTime::now();
        for (name, p, ft, mtime, len) in items {
            if *budget == 0 { break; }
            *budget -= 1;
            let sub_rel = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            if depth == 0 && out.top.len() < 40 {
                out.top.push(if ft.is_dir() { format!("{name}/") } else { name.clone() });
            }
            if ft.is_dir() {
                out.dirs += 1;
                if !home && depth + 1 < max_depth && !name.starts_with('.') && !summary_skip_dir(&name) {
                    walk(&p, &sub_rel, depth + 1, max_depth, home, out, budget, recent);
                }
            } else if ft.is_file() {
                out.files += 1;
                let age = now.duration_since(mtime).map(|d| d.as_secs()).unwrap_or(0);
                recent.push((sub_rel, len, age));
            }
        }
    }
    let mut recent_secs: Vec<(String, u64, u64)> = Vec::new();
    walk(ws, "", 0, max_depth, home, &mut out, &mut budget, &mut recent_secs);
    recent_secs.sort_by(|a, b| a.2.cmp(&b.2));
    recent_secs.truncate(6);
    out.recent = recent_secs.into_iter().map(|(p, sz, age)| (p, sz, ago_label(age))).collect();
    out
}

fn build_auto_block(ws: &Path) -> String {
    let home_dir_p = home_dir();
    let ws_canon = fs::canonicalize(ws).unwrap_or_else(|_| normalize_path(ws));
    let home_canon = fs::canonicalize(&home_dir_p).unwrap_or(home_dir_p);
    let is_home = ws_canon == home_canon;
    let sc = scan_workspace(&ws_canon, is_home);
    let mut auto = String::new();
    auto.push_str(SUMMARY_AUTO_START);
    auto.push_str("\n## Info Otomatis (auto-update)\n");
    auto.push_str(&format!("- Diperbarui: {}\n", crate::store::now_iso()));
    auto.push_str(&format!("- Lokasi: `{}`\n", ws_canon.display()));
    auto.push_str(&format!(
        "- Scan cepat: {} file, {} folder ({} level)\n",
        sc.files,
        sc.dirs,
        if is_home { 1 } else { 2 }
    ));
    if !sc.top.is_empty() {
        auto.push_str(&format!("- Isi utama: {}\n", sc.top.join(", ")));
    }
    if !sc.recent.is_empty() {
        auto.push_str("- Terakhir berubah:\n");
        for (p, sz, age) in &sc.recent {
            auto.push_str(&format!("  - `{}` ({}, {})\n", p, human_size(*sz), age));
        }
    }
    auto.push_str(SUMMARY_AUTO_END);
    auto
}

const SUMMARY_DEFAULT: &str = "# Ringkasan Workspace\n\n## Tentang\n_(belum diisi — AI mengisi ringkasan singkat tentang isi & tujuan workspace ini)_\n\n## Status Pekerjaan\n- _(belum ada catatan pekerjaan)_\n\n## File Penting\n- _(belum ada)_\n";

/// Pastikan file ringkasan workspace ada & bagian auto-update-nya segar.
/// Mengembalikan (isi_file, ditulis_ulang).
pub fn ensure_workspace_summary_file(ws: &Path) -> (String, bool) {
    if ws.as_os_str().is_empty() || !ws.is_dir() {
        return (String::new(), false);
    }
    if normalize_path(ws) == Path::new("/") {
        return (String::new(), false);
    }
    let path = ws.join(SUMMARY_FILE);
    // Migrasi dari nama lama .md -> .txt tanpa menghilangkan isi.
    let legacy = ws.join("RINGKASAN_WORKSPACE.md");
    if !path.exists() && legacy.is_file() {
        let _ = fs::rename(&legacy, &path);
    }
    let existing = fs::read_to_string(&path).ok();
    let semantic = match &existing {
        Some(txt) => {
            let cut = txt.split(SUMMARY_AUTO_START).next().unwrap_or("").trim_end().to_string();
            if cut.trim().is_empty() {
                SUMMARY_DEFAULT.trim_end().to_string()
            } else {
                cut
            }
        }
        None => SUMMARY_DEFAULT.trim_end().to_string(),
    };
    let auto = build_auto_block(ws);
    let content = format!("{semantic}\n\n{auto}\n");
    let changed = existing.as_deref() != Some(content.as_str());
    if changed {
        let _ = fs::write(&path, &content);
    }
    (content, changed)
}

fn op_summary(ws: &Path) -> Result<Value, String> {
    if ws.as_os_str().is_empty() || !ws.is_dir() {
        return Err(format!("workspace bukan folder: {}", ws.display()));
    }
    let (content, changed) = ensure_workspace_summary_file(ws);
    let sp = ws.join(SUMMARY_FILE);
    let chars = content.chars().count();
    Ok(json!({
        "summary_path": sp.display().to_string(),
        "content": content.chars().take(9000).collect::<String>(),
        "chars": chars,
        "updated": changed
    }))
}

fn host_name() -> String {
    for key in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(h) = std::env::var(key) {
            let t = h.trim();
            if !t.is_empty() {
                return t.to_string();
            }
        }
    }
    if let Ok(h) = fs::read_to_string("/etc/hostname") {
        let t = h.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    if let Ok(out) = Command::new("hostname").output() {
        let t = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !t.is_empty() {
            return t;
        }
    }
    "unknown".to_string()
}

fn user_name() -> String {
    for key in ["USER", "USERNAME", "LOGNAME"] {
        if let Ok(u) = std::env::var(key) {
            let t = u.trim();
            if !t.is_empty() {
                return t.to_string();
            }
        }
    }
    "user".to_string()
}

pub fn sysinfo_value(ws: &Path) -> Value {
    let os = std::env::consts::OS;
    let shell = if cfg!(windows) {
        std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string())
    } else {
        std::env::var("SHELL").unwrap_or_else(|_| "sh".to_string())
    };
    json!({
        "ok": true,
        "bridge": "active",
        "real": true,
        "platform": os,
        "os": os,
        "family": std::env::consts::FAMILY,
        "arch": std::env::consts::ARCH,
        "hostname": host_name(),
        "host": host_name(),
        "user": user_name(),
        "home": home_dir().display().to_string(),
        "cwd": std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_default(),
        "workspace": ws.display().to_string(),
        "shell": shell,
        "path_sep": if cfg!(windows) { "\\" } else { "/" },
        "is_windows": cfg!(windows),
        "is_mac": cfg!(target_os = "macos"),
        "is_linux": cfg!(target_os = "linux"),
        "pid": std::process::id()
    })
}

fn op_sysinfo(ws: &Path) -> Result<Value, String> {
    Ok(sysinfo_value(ws))
}

fn op_info(ws: &Path) -> Result<Value, String> {
    let info = sysinfo_value(ws);
    Ok(json!({
        "workspace": ws.display().to_string(),
        "home": home_dir().display().to_string(),
        "exists": ws.exists(),
        "is_dir": ws.is_dir(),
        "os": info["os"].clone(),
        "platform": info["platform"].clone(),
        "arch": info["arch"].clone(),
        "host": info["host"].clone(),
        "user": info["user"].clone(),
        "shell": info["shell"].clone(),
        "path_sep": info["path_sep"].clone(),
        "bridge": "active"
    }))
}

pub fn handle_with_workspace(req: &Value, workspace: &str) -> String {
    let ws = workspace_root(req, workspace);
    let op = req
        .get("op")
        .or_else(|| req.get("tool"))
        .or_else(|| req.get("action"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let op = op.replace('-', "_");
    let res = match op.as_str() {
        "read" | "read_file" | "cat" => op_read(req, &ws),
        "write" | "write_file" | "create" | "create_file" => op_write(req, false, &ws),
        "append" | "append_file" => op_write(req, true, &ws),
        "edit" | "edit_file" | "replace" | "patch" => op_edit(req, &ws),
        "list" | "ls" | "dir" | "list_dir" => op_list(req, &ws),
        "mkdir" | "make_dir" | "create_dir" => op_mkdir(req, &ws),
        "remove" | "rm" | "delete" | "delete_file" | "rmdir" => op_remove(req, &ws),
        "move" | "mv" | "rename" => op_move(req, &ws),
        "exec" | "run" | "bash" | "shell" | "terminal" => op_exec(req, &ws),
        "workspace" | "info" | "pwd" | "cwd" => op_info(&ws),
        "sysinfo" | "system" | "system_info" | "host" | "host_info" | "probe" | "whoami" | "pc" => op_sysinfo(&ws),
        "summary" | "ringkasan" | "workspace_summary" | "ensure_summary" => op_summary(&ws),
        _ => Err(format!("op tidak dikenal: '{op}' (pakai: read, write, append, edit, list, mkdir, remove, move, exec)")),
    };
    let mutating = matches!(
        op.as_str(),
        "write" | "write_file" | "create" | "create_file" | "append" | "append_file"
            | "edit" | "edit_file" | "replace" | "patch" | "mkdir" | "make_dir" | "create_dir"
            | "remove" | "rm" | "delete" | "delete_file" | "rmdir" | "move" | "mv" | "rename"
            | "exec" | "run" | "bash" | "shell" | "terminal"
    );
    match res {
        Ok(mut v) => {
            if mutating && v.get("ok").and_then(|x| x.as_bool()) != Some(false) {
                let _ = ensure_workspace_summary_file(&ws);
            }
            if let Some(obj) = v.as_object_mut() {
                obj.insert("ok".to_string(), Value::Bool(true));
                obj.insert("workspace".to_string(), Value::String(ws.display().to_string()));
            }
            v.to_string()
        }
        Err(e) => json!({"ok": false, "error": e, "workspace": ws.display().to_string()}).to_string(),
    }
}

pub fn handle(req: &Value) -> String {
    handle_with_workspace(req, "")
}
