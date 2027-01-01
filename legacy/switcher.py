#!/usr/bin/env python3
"""Claude Desktop account switcher core.

- decrypt/encrypt Claude Desktop v11 cookies (key from gnome-keyring)
- inject claude.ai session cookies into ~/.config/Claude/Cookies
- account store (accounts.json)
- claude.ai API helpers (account, conversations, completion SSE, continue chat)
- kill / launch Claude Desktop
"""
import hashlib
import json
import os
import shutil
import sqlite3
import subprocess
import sys
import time
import uuid as uuidlib
from datetime import datetime
from pathlib import Path

from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes

try:
    import curl_cffi.requests as cr
except Exception:  # pragma: no cover
    cr = None

ROOT = Path(__file__).resolve().parent
CFG_DIR = Path.home() / ".config" / "Claude"
COOKIES_DB = CFG_DIR / "Cookies"
CONFIG_JSON = CFG_DIR / "config.json"
STORE = ROOT / "accounts.json"
SETTINGS = ROOT / "settings.json"
LAST_CHAT = ROOT / "last_chat.json"
MEMORY = ROOT / "memory.json"
MEMORY_MAX_CHARS = 48000
LOG = ROOT / "switcher.log"
_WRAPPER = Path.home() / ".local/bin/claude-desktop"
DESKTOP_BIN = str(_WRAPPER) if _WRAPPER.exists() else "/usr/lib/claude-desktop/claude-desktop"
KEYRING_LABEL = "Claude Safe Storage"
SCHEMA = "chrome_libsecret_os_crypt_password_v2"
API = "https://claude.ai/api"
MODEL = "claude-sonnet-5-5"
ZERO_UUID = "00000000-0000-4000-8000-000000000000"


def now_iso():
    return datetime.now().strftime("%Y-%m-%d %H:%M:%S")


def log(*a):
    line = f"{now_iso()} " + " ".join(str(x) for x in a)
    print(line, flush=True)
    try:
        with open(LOG, "a") as f:
            f.write(line + "\n")
    except Exception:
        pass


# ---------------------------------------------------------------- keyring/crypto
_key_cache = None


def get_keyring_key():
    global _key_cache
    if _key_cache:
        return _key_cache
    import secretstorage

    bus = secretstorage.dbus_init()
    for col in secretstorage.get_all_collections(bus):
        for it in col.get_all_items():
            if it.get_label() == KEYRING_LABEL:
                _key_cache = it.get_secret()
                return _key_cache
    # create like Electron would
    col = secretstorage.get_default_collection(bus)
    secret = os.urandom(24)
    col.create_item(KEYRING_LABEL, {"xdg:schema": SCHEMA, "application": "Claude"}, secret, replace=True)
    _key_cache = secret
    return secret


def _aes_cbc(key, iv=b" " * 16):
    return Cipher(algorithms.AES(key), modes.CBC(iv))


def encrypt_cookie(host_key: str, value: str, key: bytes) -> bytes:
    k = hashlib.pbkdf2_hmac("sha1", key, b"saltysalt", 1, 16)
    plain = hashlib.sha256(host_key.encode()).digest() + value.encode("utf-8")
    pad = 16 - (len(plain) % 16)
    plain += bytes([pad]) * pad
    enc = _aes_cbc(k).encryptor()
    return b"v11" + enc.update(plain) + enc.finalize()


def decrypt_cookie(host_key: str, blob: bytes, key: bytes):
    if not blob or blob[:3] != b"v11" or (len(blob) - 3) % 16:
        return None
    k = hashlib.pbkdf2_hmac("sha1", key, b"saltysalt", 1, 16)
    dec = _aes_cbc(k).decryptor()
    p = dec.update(blob[3:]) + dec.finalize()
    pad = p[-1]
    if pad < 1 or pad > 16 or p[-pad:] != bytes([pad]) * pad:
        return None
    p = p[:-pad]
    if p[:32] != hashlib.sha256(host_key.encode()).digest():
        return None
    return p[32:].decode("utf-8", "replace")


def chromium_time(dt=None):
    t = time.time() if dt is None else (dt if isinstance(dt, (int, float)) else dt.timestamp())
    return int((t + 11644473600) * 1_000_000)


# ---------------------------------------------------------------- desktop proc
def desktop_running():
    return subprocess.run(["pgrep", "-x", "claude-desktop"], capture_output=True).returncode == 0


def notify(title, msg=""):
    try:
        args = ["notify-send", "-a", "Claude Rotator", "-t", "4000", title]
        if msg:
            args.append(str(msg))
        subprocess.run(args, timeout=3, check=False)
    except Exception:
        pass


# ---------------------------------------------------------------- Hyprland helpers
def _hyprctl(*args, timeout=5):
    if not shutil.which("hyprctl"):
        return ""
    try:
        r = subprocess.run(["hyprctl", *args], capture_output=True, text=True, timeout=timeout)
        return r.stdout if r.returncode == 0 else ""
    except Exception:
        return ""


def hypr_eval(code):
    return _hyprctl("eval", code)


def hypr_clients():
    try:
        return json.loads(_hyprctl("clients", "-j") or "[]")
    except Exception:
        return []


def hypr_active_workspace():
    try:
        mons = json.loads(_hyprctl("monitors", "-j") or "[]")
        for m in mons:
            if m.get("focused"):
                return m["activeWorkspace"]["id"]
        if mons:
            return mons[0]["activeWorkspace"]["id"]
    except Exception:
        pass
    return None


def claude_workspace():
    """Workspace id where Claude Desktop window lives (fallback: active workspace)."""
    for c in hypr_clients():
        if c.get("class") == "com.anthropic.Claude":
            ws = c.get("workspace") or {}
            if ws.get("id") is not None:
                return ws.get("id")
            if ws.get("name"):
                return ws.get("name")
    return hypr_active_workspace()


def ensure_farm_rule():
    """Send every farm Brave window to a hidden special workspace (never on screen)."""
    if not shutil.which("hyprctl"):
        return False
    out = hypr_eval('hl.window_rule({ match = { class = "claude-farm" }, workspace = "special:claudefarm" })')
    return not out.lower().startswith("error")


def kill_desktop():
    subprocess.run(["pkill", "-x", "claude-desktop"], check=False)
    for _ in range(20):
        time.sleep(0.3)
        if not desktop_running():
            return
    subprocess.run(["pkill", "-9", "-x", "claude-desktop"], check=False)
    time.sleep(0.5)


def _desktop_cmd(url=None):
    cmd = f"{DESKTOP_BIN} --password-store=gnome-libsecret"
    if url:
        import shlex
        cmd += " " + shlex.quote(url)
    return cmd


def launch_desktop(workspace=None, silent=False, url=None):
    """Launch Claude Desktop.

    silent=True (Hyprland): map the window onto `workspace` (or the workspace
    Claude was on) without switching the user's active workspace/focus.
    """
    launched_hypr = False
    if silent and shutil.which("hyprctl"):
        ws = workspace if workspace not in (None, "") else hypr_active_workspace()
        if ws is not None:
            cmd = ("env -u http_proxy -u https_proxy -u HTTP_PROXY -u HTTPS_PROXY "
                   "-u all_proxy -u ALL_PROXY " + _desktop_cmd(url))
            code = ("hl.dispatch(hl.dsp.exec_cmd(" + json.dumps(cmd) +
                    ", { workspace = " + json.dumps(f"{ws} silent") + " }))")
            out = hypr_eval(code)
            if not out.lower().startswith("error"):
                launched_hypr = True
                for _ in range(10):
                    time.sleep(0.3)
                    if desktop_running():
                        return True
    if not launched_hypr:
        env = os.environ.copy()
        for k in ("http_proxy", "https_proxy", "HTTP_PROXY", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"):
            env.pop(k, None)
        logf = open("/tmp/claude_desktop_launch.log", "w")
        cmd = [DESKTOP_BIN, "--password-store=gnome-libsecret"]
        if url:
            cmd.append(url)
        subprocess.Popen(cmd, env=env, stdout=logf, stderr=logf, start_new_session=True)
    for _ in range(50):
        time.sleep(0.5)
        if desktop_running():
            return True
    return False


def inject_cookies(cookies: dict, org_uuid: str = "", account_uuid: str = ""):
    key = get_keyring_key()
    kill_desktop()
    if COOKIES_DB.exists():
        shutil.copy2(COOKIES_DB, str(COOKIES_DB) + ".bak")
    db = sqlite3.connect(str(COOKIES_DB))
    tnow = chromium_time()
    exp = chromium_time(time.time() + 30 * 86400)
    db.execute("DELETE FROM cookies WHERE host_key IN ('claude.ai','.claude.ai')")
    rows = []
    host_only_prefixes = ("__Host-", "__Secure-")
    for name, value in cookies.items():
        if not isinstance(value, str) or value == "":
            continue
        host = "claude.ai" if name.startswith(host_only_prefixes) else ".claude.ai"
        blob = encrypt_cookie(host, value, key)
        httponly = 1 if name in ("sessionKey", "cf_clearance", "__cf_bm", "__Host-Http-ant_t4", "sessionKeyLC", "__Secure-next-auth.session-token") else 0
        samesite = 0 if name in ("cf_clearance", "__cf_bm") else 1
        expires = 0 if name in ("__Host-Http-ant_t4",) else exp
        has_exp = 1 if expires else 0
        rows.append((tnow, host, "", name, "", blob, "/", expires, 1, httponly, tnow, has_exp, 1, 1, samesite, 2, 443, tnow, 1, 1))
        if name in ("cf_clearance", "__cf_bm"):
            rows.append((tnow, host, "https://claude.ai", name, "", blob, "/", expires, 1, httponly, tnow, has_exp, 1, 1, samesite, 2, 443, tnow, 1, 0))
    if org_uuid and not any(r[3] == "lastActiveOrg" for r in rows):
        blob = encrypt_cookie(".claude.ai", org_uuid, key)
        rows.append((tnow, ".claude.ai", "", "lastActiveOrg", "", blob, "/", exp, 1, 0, tnow, 1, 1, 1, 1, 2, 443, tnow, 2, 1))
    db.executemany(
        "INSERT OR REPLACE INTO cookies(creation_utc,host_key,top_frame_site_key,name,value,encrypted_value,path,expires_utc,is_secure,is_httponly,last_access_utc,has_expires,is_persistent,priority,samesite,source_scheme,source_port,last_update_utc,source_type,has_cross_site_ancestor) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        rows,
    )
    db.commit()
    db.close()
    try:
        cfg = json.loads(CONFIG_JSON.read_text())
        if account_uuid:
            cfg["lastKnownAccountUuid"] = account_uuid
        CONFIG_JSON.write_text(json.dumps(cfg, indent="\t"))
    except Exception:
        pass
    return len(rows)


def active_cookies():
    """Decrypt all claude.ai cookies from the Desktop profile DB."""
    key = get_keyring_key()
    out = {}
    if not COOKIES_DB.exists():
        return out
    db = sqlite3.connect(f"file:{COOKIES_DB}?mode=ro", uri=True)
    try:
        for host, name, blob in db.execute("SELECT host_key,name,encrypted_value FROM cookies WHERE host_key LIKE '%claude.ai'"):
            val = decrypt_cookie(host, blob, key)
            if val is not None:
                out[name] = val
    finally:
        db.close()
    return out


# ---------------------------------------------------------------- account store
def load_accounts():
    if not STORE.exists():
        return []
    try:
        return json.loads(STORE.read_text())
    except Exception:
        return []


def save_accounts(accs):
    tmp = STORE.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(accs, indent=2))
    tmp.replace(STORE)


def load_settings():
    base = {"auto_rotate": False, "carry_chat": True, "memory": True}
    if SETTINGS.exists():
        try:
            base.update(json.loads(SETTINGS.read_text()))
        except Exception:
            pass
    return base


def save_settings(s):
    SETTINGS.write_text(json.dumps(s, indent=2))


def find_account(acc_id=None, email=None, account_uuid=None, session_key=None):
    for a in load_accounts():
        if acc_id and a.get("id") == acc_id:
            return a
        if email and a.get("email") == email:
            return a
        if account_uuid and a.get("account_uuid") == account_uuid:
            return a
        if session_key and a.get("cookies", {}).get("sessionKey") == session_key:
            return a
    return None


def add_account(email, cookies, account_uuid="", org_uuid="", status="ready", notes=""):
    accs = load_accounts()
    existing = None
    for a in accs:
        if a.get("email") == email or (account_uuid and a.get("account_uuid") == account_uuid):
            existing = a
            break
    rec = existing or {"id": uuidlib.uuid4().hex[:10], "added_at": now_iso()}
    rec.update({"email": email, "cookies": cookies, "account_uuid": account_uuid,
                "org_uuid": org_uuid, "status": rec.get("status", status) if existing else status,
                "notes": notes or rec.get("notes", "")})
    if not existing:
        accs.append(rec)
    save_accounts(accs)
    return rec


def update_account(acc_id, **fields):
    accs = load_accounts()
    for a in accs:
        if a.get("id") == acc_id:
            a.update(fields)
            save_accounts(accs)
            return a
    return None


# ---------------------------------------------------------------- claude.ai API
def _session():
    if cr is None:
        raise RuntimeError("curl_cffi missing")
    return cr.Session(impersonate="chrome124", trust_env=False)


def _headers(cookies, conv_uuid=None):
    h = {"Accept": "application/json", "Content-Type": "application/json",
         "Origin": "https://claude.ai", "Referer": "https://claude.ai/new",
         "anthropic-client-platform": "web_claude_ai", "anthropic-client-version": "1.0.0"}
    if conv_uuid:
        h["Referer"] = f"https://claude.ai/chat/{conv_uuid}"
    return h


def api_get(cookies, path, timeout=25):
    s = _session()
    r = s.get(API + path, cookies=cookies, headers=_headers(cookies), timeout=timeout)
    try:
        return r.status_code, r.json()
    except Exception:
        return r.status_code, r.text[:1000]


def api_post(cookies, path, payload, timeout=30, stream=False):
    s = _session()
    return s.post(API + path, cookies=cookies, headers=_headers(cookies), json=payload, timeout=timeout, stream=stream)


def fetch_account_info(cookies):
    st, acct = api_get(cookies, "/account")
    if st != 200 or not isinstance(acct, dict):
        return None
    org = cookies.get("lastActiveOrg")
    if not org:
        try:
            org = acct["memberships"][0]["organization"]["uuid"]
        except Exception:
            org = ""
    return {"email": acct.get("email_address"), "account_uuid": acct.get("uuid"),
            "org_uuid": org, "full_name": acct.get("full_name"), "display_name": acct.get("display_name")}


def list_conversations(cookies, org_uuid, limit=20):
    st, d = api_get(cookies, f"/organizations/{org_uuid}/chat_conversations_v2?limit={limit}&offset=0&archived=false")
    if st != 200 or not isinstance(d, dict):
        return []
    return d.get("data", [])


def get_conversation(cookies, org_uuid, conv_uuid):
    st, d = api_get(cookies, f"/organizations/{org_uuid}/chat_conversations/{conv_uuid}")
    if st != 200 or not isinstance(d, dict):
        return None
    return d


def create_conversation(cookies, org_uuid):
    new_id = str(uuidlib.uuid4())
    r = api_post(cookies, f"/organizations/{org_uuid}/chat_conversations", {"uuid": new_id, "name": ""}, timeout=25)
    if r.status_code not in (200, 201):
        raise RuntimeError(f"create_conversation {r.status_code}: {r.text[:200]}")
    try:
        return r.json().get("uuid", new_id)
    except Exception:
        return new_id


def parse_sse(text):
    chunks = []
    events = []
    for line in text.splitlines():
        line = line.strip()
        if not line.startswith("data:"):
            continue
        data = line[5:].strip()
        if not data or data == "[DONE]":
            continue
        try:
            ev = json.loads(data)
        except Exception:
            continue
        events.append(ev)
        if ev.get("type") == "completion" and isinstance(ev.get("completion"), str):
            chunks.append(ev["completion"])
    return "".join(chunks), events


def send_message(cookies, org_uuid, conv_uuid, prompt, model=MODEL, parent_uuid=ZERO_UUID, timeout=120):
    payload = {"prompt": prompt, "parent_message_uuid": parent_uuid, "timezone": "Asia/Jakarta",
               "attachments": [], "files": [], "model": model}
    r = api_post(cookies, f"/organizations/{org_uuid}/chat_conversations/{conv_uuid}/completion", payload, timeout=timeout)
    if r.status_code != 200:
        return {"ok": False, "status": r.status_code, "error": r.text[:500]}
    reply, events = parse_sse(r.text)
    limit = None
    for ev in events:
        if isinstance(ev, dict) and ev.get("messageLimit"):
            limit = ev["messageLimit"]
    return {"ok": True, "status": 200, "reply": reply, "message_limit": limit}


def transcript_from_conversation(conv):
    lines = []
    for m in conv.get("chat_messages", []) if isinstance(conv, dict) else []:
        sender = m.get("sender", "?")
        text = m.get("text") or ""
        if not text:
            continue
        name = "User" if sender == "human" else ("Assistant" if sender == "assistant" else sender)
        lines.append(f"[{name}]\n{text.strip()}")
    return "\n\n".join(lines)


def latest_transcript(cookies, org_uuid):
    convs = list_conversations(cookies, org_uuid, limit=5)
    if not convs:
        return None
    # list is usually newest first, but sort defensively
    convs.sort(key=lambda c: c.get("updated_at") or "", reverse=True)
    for c in convs:
        detail = get_conversation(cookies, org_uuid, c["uuid"])
        if not detail or not detail.get("chat_messages"):
            continue
        return {"uuid": c["uuid"], "name": detail.get("name") or c.get("name") or "",
                "updated_at": detail.get("updated_at"), "transcript": transcript_from_conversation(detail),
                "messages": detail.get("chat_messages", [])}
    return None


def continue_chat(old_cookies, old_org, new_cookies, new_org, transcript_info=None):
    info = transcript_info or latest_transcript(old_cookies, old_org)
    if not info or not info.get("transcript"):
        return {"ok": False, "error": "no previous conversation found"}
    transcript = info["transcript"]
    if len(transcript) > 60000:
        transcript = "...(earlier part truncated)...\n\n" + transcript[-60000:]
    new_conv = create_conversation(new_cookies, new_org)
    prompt = (
        "We are continuing a conversation that was started in a previous session. "
        "Here is the transcript so far:\n\n" + transcript +
        "\n\n---\nContinue from where this conversation left off. Reply with a short acknowledgement "
        "that you have the context and are ready to continue, then wait for my next message."
    )
    res = send_message(new_cookies, new_org, new_conv, prompt)
    return {"ok": res.get("ok", False), "new_conversation_uuid": new_conv,
            "old_conversation_uuid": info.get("uuid"), "old_name": info.get("name"),
            "reply": res.get("reply", "")[:300], "status": res.get("status"), "error": res.get("error")}


# ---------------------------------------------------------------- high level
def active_info():
    cookies = active_cookies()
    if not cookies.get("sessionKey"):
        return {"logged_in": False, "desktop_running": desktop_running()}
    info = fetch_account_info(cookies)
    if not info:
        return {"logged_in": False, "desktop_running": desktop_running(), "reason": "invalid session"}
    acc = find_account(email=info["email"], account_uuid=info["account_uuid"], session_key=cookies.get("sessionKey"))
    return {"logged_in": True, "desktop_running": desktop_running(), "email": info["email"],
            "account_uuid": info["account_uuid"], "org_uuid": info["org_uuid"],
            "display_name": info.get("display_name"), "account_id": acc.get("id") if acc else None,
            "last_used": acc.get("last_used") if acc else None}


def switch_account(acc_id, carry_chat=None, mark_old_status=None):
    settings = load_settings()
    if carry_chat is None:
        carry_chat = settings.get("carry_chat", True)
    accs = load_accounts()
    target = next((a for a in accs if a.get("id") == acc_id), None)
    if not target:
        return {"ok": False, "error": "account not found"}
    old_cookies = active_cookies()
    old_org = old_cookies.get("lastActiveOrg", "")
    old_info = None
    old_acc = None
    if old_cookies.get("sessionKey"):
        old_info = fetch_account_info(old_cookies)
        if old_info:
            old_acc = find_account(email=old_info["email"], account_uuid=old_info["account_uuid"])
    old_transcript = None
    memory_on = settings.get("memory", True)
    same_account = bool(old_info and old_info.get("email") == target.get("email"))
    if old_info and not same_account:
        try:
            old_org = old_info.get("org_uuid") or old_org
            old_transcript = latest_transcript(old_cookies, old_org)
        except Exception as e:
            log("capture transcript failed:", repr(e)[:150])
    if old_transcript and memory_on:
        try:
            mem = save_memory(old_transcript.get("transcript"), {
                "from_email": old_info.get("email"), "org_uuid": old_org,
                "uuid": old_transcript.get("uuid"), "name": old_transcript.get("name"),
                "conversation_updated_at": old_transcript.get("updated_at"),
            })
            log("memory saved chars=", len(mem.get("transcript") or ""), "from", old_info.get("email"))
        except Exception as e:
            log("memory save failed:", repr(e)[:150])
    if carry_chat and old_transcript and not same_account:
        try:
            LAST_CHAT.write_text(json.dumps({
                "from_email": old_info.get("email"), "org_uuid": old_org,
                "uuid": old_transcript.get("uuid"), "name": old_transcript.get("name"),
                "updated_at": old_transcript.get("updated_at"),
                "transcript": old_transcript.get("transcript", ""),
                "saved_at": now_iso(),
            }, ensure_ascii=False, indent=1))
        except Exception as e:
            log("save last chat failed:", repr(e)[:150])
    # inject + create continuation chat, then launch target (silent: stays on Claude's workspace)
    desk_ws = claude_workspace()
    n = inject_cookies(target["cookies"], target.get("org_uuid", ""), target.get("account_uuid", ""))
    log(f"injected {n} cookie rows for {target.get('email')} (workspace {desk_ws})")
    cont = None
    if carry_chat and old_transcript and old_info and not same_account:
        try:
            cont = continue_chat(old_cookies, old_org, target["cookies"], target.get("org_uuid", ""), old_transcript)
            log("continue chat:", json.dumps({k: v for k, v in cont.items() if k != "reply"})[:300])
        except Exception as e:
            cont = {"ok": False, "error": repr(e)[:200]}
            log("continue chat failed:", cont["error"])
    launch_url = None
    if isinstance(cont, dict) and cont.get("ok") and cont.get("new_conversation_uuid"):
        launch_url = f"claude://claude.ai/chat/{cont['new_conversation_uuid']}"
    launched = launch_desktop(workspace=desk_ws, silent=True, url=launch_url)
    # update store statuses
    accs = load_accounts()
    for a in accs:
        if a.get("id") == target.get("id"):
            a["status"] = "active"
            a["last_used"] = now_iso()
        elif old_acc and a.get("id") == old_acc.get("id") and mark_old_status:
            a["status"] = mark_old_status
        elif a.get("status") == "active":
            a["status"] = "ready"
    save_accounts(accs)
    return {"ok": bool(launched), "launched": launched, "account": target.get("email"),
            "continued": cont, "old_account": old_info.get("email") if old_info else None,
            "launch_url": launch_url}


def import_cookies_file(path, status="ready"):
    data = json.load(open(path))
    info = fetch_account_info(data)
    if not info:
        return {"ok": False, "error": "invalid cookies"}
    rec = add_account(info["email"], data, info["account_uuid"], info["org_uuid"], status=status)
    return {"ok": True, "account": rec}


def get_last_chat():
    if not LAST_CHAT.exists():
        return None
    try:
        return json.loads(LAST_CHAT.read_text())
    except Exception:
        return None


def get_memory():
    if not MEMORY.exists():
        return {}
    try:
        d = json.loads(MEMORY.read_text())
        return d if isinstance(d, dict) else {}
    except Exception:
        return {}


def save_memory(transcript, meta=None):
    text = (transcript or "").strip()
    if not text:
        return get_memory()
    if len(text) > MEMORY_MAX_CHARS:
        text = "...(older context truncated)...\n" + text[-MEMORY_MAX_CHARS:]
    data = dict(meta or {})
    data["transcript"] = text
    data["chars"] = len(text)
    data["saved_at"] = now_iso()
    tmp = MEMORY.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(data, ensure_ascii=False, indent=1))
    tmp.replace(MEMORY)
    return data


def memory_meta(mem=None):
    m = mem if mem is not None else get_memory()
    if not m or not m.get("transcript"):
        return {"available": False, "chars": 0, "saved_at": None, "from_email": None}
    return {"available": True, "chars": len(m.get("transcript") or ""),
            "saved_at": m.get("saved_at"), "from_email": m.get("from_email"),
            "uuid": m.get("uuid"), "name": m.get("name")}


def capture_memory_from_active():
    """Capture latest conversation transcript of the active account into memory.json."""
    info = active_info()
    if not info.get("logged_in"):
        return {"ok": False, "error": "no active session"}
    ck = active_cookies()
    t = latest_transcript(ck, info["org_uuid"])
    if not t or not t.get("transcript"):
        return {"ok": False, "error": "no conversation found"}
    mem = save_memory(t.get("transcript"), {
        "from_email": info.get("email"), "org_uuid": info.get("org_uuid"),
        "uuid": t.get("uuid"), "name": t.get("name"),
        "conversation_updated_at": t.get("updated_at"),
    })
    log("memory captured chars=", len(mem.get("transcript") or ""), "from", info.get("email"))
    return {"ok": True, "memory": memory_meta(mem)}


def continue_in_active():
    info = active_info()
    if not info.get("logged_in"):
        return {"ok": False, "error": "no active session"}
    lc = get_last_chat()
    if not lc or not lc.get("transcript"):
        return {"ok": False, "error": "no saved transcript"}
    ck = active_cookies()
    res = continue_chat(ck, info["org_uuid"], ck, info["org_uuid"], {"uuid": lc.get("uuid"), "name": lc.get("name"), "transcript": lc["transcript"]})
    log("continue_in_active:", json.dumps({k: v for k, v in res.items() if k != "reply"})[:250])
    return res


def rotate_to_next(mark_old_status="limited", carry_chat=True):
    """Switch to the next ready account (auto-rotate on limit)."""
    active = active_info()
    accs = load_accounts()
    active_id = active.get("account_id")
    # mark active limited/current
    if active_id and mark_old_status:
        update_account(active_id, status=mark_old_status, last_limited=now_iso())
    accs = load_accounts()
    candidates = [a for a in accs if a.get("id") != active_id and a.get("status") not in ("limited", "dead", "disabled")]
    if not candidates:
        log("rotate: no ready account available")
        return {"ok": False, "error": "no ready account in pool (farm more accounts)"}
    nxt = candidates[0]
    res = switch_account(nxt["id"], carry_chat=carry_chat)
    log("rotate_to_next ->", nxt.get("email"), "ok=", res.get("ok"))
    return res


def _cli():
    cmd = sys.argv[1] if len(sys.argv) > 1 else "status"
    if cmd == "status":
        ck = active_cookies()
        print("active cookies:", sorted(ck.keys()))
        print("sessionKey:", (ck.get("sessionKey") or "")[:28] + "...")
        print("info:", active_info())
    elif cmd == "import":
        print(import_cookies_file(sys.argv[2]))
    elif cmd == "switch":
        print(switch_account(sys.argv[2], carry_chat="--no-carry" not in sys.argv))
    elif cmd == "restart":
        kill_desktop()
        print("launched:", launch_desktop())


if __name__ == "__main__":
    _cli()
