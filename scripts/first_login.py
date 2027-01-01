#!/usr/bin/env python3
"""First-account login helper for Claude Rust.

Drives a real headed Chromium (Patchright, anti-detect) through Claude's email
magic-link login so Cloudflare accepts the API requests, then prints the
resulting claude.ai cookies as JSON for the Rust app.

Output protocol (one line per message on stdout):
  STAGE <human readable progress>
  RESULT {"ok":true,"email":...,"account_uuid":...,"org_uuid":...,"cookies":{...}}
  RESULT {"ok":false,"error":"...","code":"..."}

All diagnostics go to stderr.

Usage:
  first_login.py --email a@b.c [--timeout 200] [--attempt-id x] [--proxy url]
  first_login.py --mode cf [--ua "<WebView UA>"] [--timeout 45] [--proxy url]

Mode "cf" only refreshes Cloudflare clearance (cf_clearance/__cf_bm/_cfuvid)
for the given User-Agent so the main WebView can pass the challenge without a
login round-trip. Output: RESULT {"ok":true,"ua":...,"cookies":{...}}
"""
import json
import os
import re
import shutil
import sys
import tempfile
import time
import urllib.request

COOKIE_DOMAIN = "https://claude.ai"
NOOP = "https://noopmail.org/api"


def log(*a):
    print(*a, file=sys.stderr, flush=True)


def emit(line):
    print(line, flush=True)


def parse_args():
    opts = {
        "email": "",
        "timeout": 90,
        "attempt_id": "",
        "proxy": os.environ.get("CR_PROXY", "http://127.0.0.1:40000"),
        "headless": False,
        "mode": "auto",
        "ua": "",
    }
    args = sys.argv[1:]
    i = 0
    while i < len(args):
        a = args[i]
        if a == "--email" and i + 1 < len(args):
            opts["email"] = args[i + 1]
            i += 2
        elif a == "--timeout" and i + 1 < len(args):
            try:
                opts["timeout"] = int(args[i + 1])
            except ValueError:
                pass
            i += 2
        elif a == "--attempt-id" and i + 1 < len(args):
            opts["attempt_id"] = args[i + 1]
            i += 2
        elif a == "--proxy" and i + 1 < len(args):
            opts["proxy"] = args[i + 1]
            i += 2
        elif a == "--headless":
            opts["headless"] = True
            i += 1
        elif a == "--mode" and i + 1 < len(args):
            opts["mode"] = args[i + 1]
            i += 2
        elif a == "--ua" and i + 1 < len(args):
            opts["ua"] = args[i + 1]
            i += 2
        else:
            i += 1
    return opts


def find_link(text):
    if not text:
        return None
    m = re.search(r"https://claude\.ai/magic-link#[A-Za-z0-9_\-:.=+/%~]+", text)
    return m.group(0) if m else None


def http_json(url, body=None, timeout=20):
    data = None
    headers = {"User-Agent": "Mozilla/5.0", "Accept": "application/json"}
    if body is not None:
        data = json.dumps(body).encode()
        headers["Content-Type"] = "application/json"
    req = urllib.request.Request(url, data=data, headers=headers,
                                 method="POST" if data else "GET")
    with urllib.request.urlopen(req, timeout=timeout) as r:
        return json.loads(r.read().decode("utf-8", "replace") or "null")


def poll_mailbox(local, dom, deadline, seen):
    """Return (link_or_None). Look up list then fetch each new message detail."""
    body = {"e": local, "d": dom}
    while time.time() < deadline:
        try:
            msgs = http_json(NOOP + "/c", body)
        except Exception as e:
            log("mail list err", str(e)[:120])
            msgs = None
        if isinstance(msgs, list):
            for m in msgs:
                mid = m.get("id") or ""
                if not mid or mid in seen:
                    continue
                seen.add(mid)
                # list may carry html/text on some servers
                link = find_link(m.get("html") or "") or find_link(m.get("text") or "")
                if link:
                    return link
                try:
                    d = http_json(NOOP + "/i/" + mid)
                    if isinstance(d, dict):
                        link = find_link(d.get("html") or "") or find_link(d.get("text") or "")
                        if link:
                            return link
                except Exception as e:
                    log("mail detail err", str(e)[:120])
        time.sleep(0.2)
    return None



def x11_hide_chromium(log):
    """Geser semua jendela Chromium ke luar layar (fallback kalau CDP tidak jalan)."""
    try:
        import ctypes

        class XClassHint(ctypes.Structure):
            _fields_ = [("res_name", ctypes.c_char_p), ("res_class", ctypes.c_char_p)]

        x = ctypes.CDLL("libX11.so.6")
        x.XOpenDisplay.restype = ctypes.c_void_p
        x.XOpenDisplay.argtypes = [ctypes.c_char_p]
        dpy = x.XOpenDisplay(None)
        if not dpy:
            return
        x.XDefaultRootWindow.restype = ctypes.c_ulong
        x.XDefaultRootWindow.argtypes = [ctypes.c_void_p]
        root = x.XDefaultRootWindow(dpy)
        rr = ctypes.c_ulong()
        par = ctypes.c_ulong()
        kids = ctypes.POINTER(ctypes.c_ulong)()
        n = ctypes.c_uint()
        x.XQueryTree.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(ctypes.c_ulong),
                                 ctypes.POINTER(ctypes.c_ulong), ctypes.POINTER(ctypes.POINTER(ctypes.c_ulong)),
                                 ctypes.POINTER(ctypes.c_uint)]
        if not x.XQueryTree(dpy, root, ctypes.byref(rr), ctypes.byref(par), ctypes.byref(kids), ctypes.byref(n)):
            return
        x.XGetClassHint.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(XClassHint)]
        x.XMoveWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_int]
        x.XFlush.argtypes = [ctypes.c_void_p]
        moved = 0
        for i in range(n.value):
            w = kids[i]
            hint = XClassHint()
            if x.XGetClassHint(dpy, w, ctypes.byref(hint)):
                nm = (hint.res_name or b"").decode("utf-8", "ignore").lower()
                cl = (hint.res_class or b"").decode("utf-8", "ignore").lower()
                if ("chrom" in nm) or ("chrom" in cl) or ("chrome" in cl):
                    x.XMoveWindow(dpy, w, -32000, -32000)
                    moved += 1
        x.XFlush(dpy)
        if moved:
            log("x11: %d jendela chromium digeser keluar layar" % moved)
    except Exception as e:
        log("x11 hide err", str(e)[:120])

def run_cf_refresh(opts):
    """Dapatkan clearance Cloudflare segar lewat Chromium Patchright.

    cf_clearance terikat IP + User-Agent, jadi browser ini wajib memakai UA
    yang sama dengan WebView utama (--ua). Tidak perlu sesi login.
    """
    emit("STAGE Menyegarkan verifikasi Cloudflare…")

    def finish(payload):
        emit("RESULT " + json.dumps(payload))

    try:
        from patchright.sync_api import sync_playwright
    except Exception as e:
        finish({"ok": False, "error": "patchright tidak tersedia: %s" % e, "code": "dep"})
        return

    timeout = max(int(opts.get("timeout") or 45), 20)
    deadline = time.time() + timeout
    profile = tempfile.mkdtemp(prefix="cr-cf-")
    proxy = None
    if opts["proxy"] and opts["proxy"] != "none":
        proxy = {"server": opts["proxy"]}
    target_ua = (opts.get("ua") or "").strip()
    ctx = None

    def grab(ctx_obj):
        out = {}
        try:
            for c in ctx_obj.cookies(COOKIE_DOMAIN):
                n = c.get("name") or ""
                if n in ("cf_clearance", "__cf_bm", "_cfuvid") or n.startswith("cf_chl"):
                    out[n] = c.get("value") or ""
        except Exception:
            pass
        return out

    try:
        with sync_playwright() as p:
            launch_kw = dict(
                user_data_dir=profile,
                headless=True,
                channel="chromium",
                proxy=proxy,
                locale="en-US",
                timezone_id="Asia/Jakarta",
                viewport={"width": 1366, "height": 768},
                args=["--disable-blink-features=AutomationControlled",
                      "--no-first-run", "--no-default-browser-check"],
            )
            if target_ua:
                launch_kw["user_agent"] = target_ua
            ctx = p.chromium.launch_persistent_context(**launch_kw)
            page = ctx.pages[0] if ctx.pages else ctx.new_page()
            try:
                page.goto("https://claude.ai/login", wait_until="domcontentloaded", timeout=30000)
            except Exception as e:
                log("cf goto warn:", str(e)[:140])
            title = ""
            clicked_at = 0.0
            ua_actual = ""
            while time.time() < deadline:
                try:
                    title = page.title() or ""
                except Exception:
                    title = ""
                try:
                    ua_actual = page.evaluate("navigator.userAgent") or ""
                except Exception:
                    ua_actual = ""
                low = title.lower()
                challenge = ("just a moment" in low) or ("attention required" in low)
                cookies = grab(ctx)
                if cookies.get("cf_clearance") and not challenge:
                    time.sleep(0.7)
                    cookies = grab(ctx)
                    finish({
                        "ok": True,
                        "ua": ua_actual or target_ua,
                        "title": title[:120],
                        "cookies": cookies,
                    })
                    return
                if challenge and time.time() - clicked_at > 3.0:
                    try:
                        for f in page.frames:
                            if "challenges.cloudflare.com" in (f.url or ""):
                                box = f.frame_element().bounding_box()
                                if box and box.get("width", 0) > 20 and box.get("height", 0) > 10:
                                    page.mouse.click(
                                        box["x"] + min(30, box["width"] / 2),
                                        box["y"] + box["height"] / 2,
                                    )
                                    clicked_at = time.time()
                                break
                    except Exception:
                        pass
                time.sleep(0.4)
            finish({
                "ok": False,
                "error": "cf_clearance belum didapat (title=%s)" % title[:80],
                "code": "cf_timeout",
                "ua": ua_actual or target_ua,
                "title": title[:120],
            })
    except Exception as e:
        log("cf fatal", repr(e))
        finish({"ok": False, "error": str(e)[:300], "code": "fatal"})
    finally:
        try:
            if ctx is not None:
                ctx.close()
        except Exception:
            pass


def main():
    opts = parse_args()
    if opts["mode"] == "cf":
        run_cf_refresh(opts)
        return
    email = opts["email"].strip()
    if "@" not in email:
        emit("RESULT " + json.dumps({"ok": False, "error": "email tidak valid", "code": "bad_email"}))
        return
    local, dom = email.split("@", 1)
    deadline = time.time() + opts["timeout"]

    try:
        from patchright.sync_api import sync_playwright, TimeoutError as PWTimeout
    except Exception as e:
        emit("RESULT " + json.dumps({"ok": False, "error": "patchright tidak tersedia: %s" % e, "code": "dep"}))
        return

    profile = tempfile.mkdtemp(prefix="cr-pw-")
    has_display = bool(os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY"))
    mode = opts["mode"]
    if mode == "auto":
        mode = "headed" if has_display else "headless"
    if opts["headless"]:
        mode = "headless"
    headless = (mode == "headless")
    api_status = []

    def finish(payload):
        emit("RESULT " + json.dumps(payload))

    ctx = None
    xvfb_proc = None
    xvfb_disp = None
    if not headless:
        try:
            xvfb_bin = None
            for cand in (os.environ.get("CLAUDE_RUST_XVFB"),
                         shutil.which("Xvfb"),
                         os.path.expanduser("~/.local/bin/Xvfb"),
                         "/tmp/opencode/xvfbroot/usr/bin/Xvfb"):
                if cand and os.path.exists(cand):
                    xvfb_bin = cand
                    break
            if xvfb_bin:
                import subprocess, atexit, signal
                for n in range(95, 140):
                    if not os.path.exists("/tmp/.X%d-lock" % n) and not os.path.exists("/tmp/.X11-unix/X%d" % n):
                        xvfb_disp = n
                        break
                if xvfb_disp is not None:
                    xvfb_proc = subprocess.Popen(
                        [xvfb_bin, ":%d" % xvfb_disp, "-screen", "0", "1366x768x24", "-nolisten", "tcp"],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                    for _ in range(40):
                        if os.path.exists("/tmp/.X11-unix/X%d" % xvfb_disp):
                            break
                        if xvfb_proc.poll() is not None:
                            break
                        time.sleep(0.1)
                    if os.path.exists("/tmp/.X11-unix/X%d" % xvfb_disp):
                        os.environ["DISPLAY"] = ":%d" % xvfb_disp
                        os.environ.pop("WAYLAND_DISPLAY", None)
                        os.environ["XDG_SESSION_TYPE"] = "x11"
                        log("xvfb: helper di display terpisah :%d (tak terlihat)" % xvfb_disp)
                        def _stop_xvfb():
                            try:
                                if xvfb_proc and xvfb_proc.poll() is None:
                                    xvfb_proc.send_signal(signal.SIGTERM)
                                    try:
                                        xvfb_proc.wait(timeout=2)
                                    except Exception:
                                        xvfb_proc.kill()
                            except Exception:
                                pass
                        atexit.register(_stop_xvfb)
                    else:
                        try:
                            xvfb_proc.kill()
                        except Exception:
                            pass
                        xvfb_proc = None
                        xvfb_disp = None
        except Exception as xe:
            log("xvfb err:", str(xe)[:120])

    try:
        with sync_playwright() as p:
            proxy = None
            if opts["proxy"] and opts["proxy"] != "none":
                proxy = {"server": opts["proxy"]}
            emit("STAGE Membuka browser untuk verifikasi Cloudflare…")
            launch_kw = dict(
                user_data_dir=profile,
                headless=headless,
                proxy=proxy,
                locale="en-US",
                timezone_id="Asia/Jakarta",
                viewport={"width": 1366, "height": 768},
                args=["--disable-blink-features=AutomationControlled",
                      "--no-first-run", "--no-default-browser-check",
                      "--window-size=1366,768",
                      "--disable-features=CalculateNativeWinOcclusion",
                      "--ozone-platform=x11"]
                + ([] if xvfb_disp is not None else ["--window-position=-32000,-32000", "--start-minimized"]),
            )
            if headless:
                # pakai binary chromium penuh (new headless), bukan headless shell
                launch_kw["channel"] = "chromium"
            ctx = p.chromium.launch_persistent_context(**launch_kw)
            page = ctx.pages[0] if ctx.pages else ctx.new_page()
            cdp = None
            if not headless:
                try:
                    cdp = ctx.new_cdp_session(page)
                except Exception as e:
                    log("cdp session err", str(e)[:100])

            def hide_now():
                if headless or xvfb_disp is not None:
                    return
                if cdp is not None:
                    try:
                        w = cdp.send("Browser.getWindowForTarget")
                        wid = w.get("windowId")
                        if wid is not None:
                            try:
                                cdp.send("Browser.setWindowBounds", {
                                    "windowId": wid,
                                    "bounds": {"left": -32000, "top": -32000, "width": 1200, "height": 800},
                                })
                            except Exception as e:
                                log("cdp offscreen err", str(e)[:90])
                            try:
                                cdp.send("Browser.setWindowBounds", {
                                    "windowId": wid,
                                    "bounds": {"windowState": "minimized"},
                                })
                                b = cdp.send("Browser.getWindowBounds", {"windowId": wid})
                                st = (b or {}).get("bounds", {}).get("windowState", "")
                                if not getattr(hide_now, "_logged", False):
                                    hide_now._logged = True
                                    log("window state:", st)
                            except Exception as e:
                                log("cdp minimize err", str(e)[:90])
                    except Exception as e:
                        log("cdp hide err", str(e)[:100])
                x11_hide_chromium(log)

            hide_now()

            def on_resp(r):
                try:
                    if "/api/auth" in r.url or "/api/challenge" in r.url:
                        line = "%s %s %s cfm=%s" % (
                            r.request.method, r.status, r.url.split("/api/")[-1][:44],
                            r.headers.get("cf-mitigated", ""))
                        if r.status >= 400:
                            try:
                                body = (r.text() or "").strip().replace("\n", " ")[:200]
                                line += " body=" + body
                            except Exception as be:
                                line += " bodyerr=" + str(be)[:50]
                        api_status.append(line)
                        try:
                            if r.request.method == "POST":
                                pd = r.request.post_data or ""
                                if pd and "verify" in r.url:
                                    log("api post:", pd[:160])
                        except Exception:
                            pass
                        log("api:", line)
                except Exception:
                    pass

            page.on("response", on_resp)

            net_log = []

            def on_any_resp(r):
                try:
                    u = r.url
                    if "claude.ai" in u or "hcaptcha" in u:
                        try:
                            rt = r.request.resource_type
                        except Exception:
                            rt = "?"
                        net_log.append("%s %s %s" % (r.status, rt, u.split("://")[-1][-80:]))
                        if len(net_log) > 40:
                            del net_log[:-40]
                    if "claude.ai" in u and (r.status >= 400 or "/_next/" in u or u.endswith(".js")):
                        if r.status >= 400 or "magic" in u or "/api/" in u:
                            log("net:", r.status, u.split("claude.ai")[-1][:90])
                except Exception:
                    pass

            def on_req_fail(r):
                try:
                    log("reqfail:", r.method, r.url[:100], str(r.failure)[:70])
                except Exception:
                    pass

            page.on("pageerror", lambda e: log("pageerror:", str(e)[:220]))

            page.on("response", on_any_resp)
            page.on("requestfailed", on_req_fail)
            pending_req = {}

            def on_req_start(r):
                try:
                    if r.resource_type in ("document", "script", "xhr", "fetch", "stylesheet"):
                        pending_req[r.url] = time.time()
                except Exception:
                    pass

            def on_req_end(r):
                try:
                    pending_req.pop(r.url, None)
                except Exception:
                    pass

            page.on("request", on_req_start)
            page.on("requestfinished", on_req_end)
            page.on("request", lambda r: None)
            try:
                page.on("console", lambda m: log("console:", m.type, (m.text or "")[:160]) if m.type in ("error", "warning") else None)
            except Exception:
                pass

            # ---- 1. open login page, pass cloudflare
            emit("STAGE Menunggu halaman login Claude…")
            login_ok = False
            for attempt in range(4):
                if time.time() > deadline:
                    break
                try:
                    page.goto("https://claude.ai/login", wait_until="domcontentloaded", timeout=25000)
                    hide_now()
                except Exception as e:
                    log("goto warn:", str(e)[:120])
                end = min(deadline, time.time() + 12)
                while time.time() < end:
                    try:
                        if page.locator("input#email, input[type=email]").count() > 0:
                            login_ok = True
                            break
                    except Exception:
                        pass
                    time.sleep(0.25)
                if login_ok:
                    break
                log("login page not ready, title=", page.title()[:50], "reload", attempt + 1)
                time.sleep(1.0)
            if not login_ok:
                finish({"ok": False, "error": "halaman login tidak muncul (Cloudflare challenge)", "code": "cloudflare"})
                return

            # ---- 2. fill email + submit
            emit("STAGE Mengisi email temp & mengirim magic link…")
            sent = False
            clicks = 0
            clicked_at = 0.0
            while time.time() < deadline and not sent:
                if any(s.startswith("POST 2") for s in api_status):
                    sent = True
                    break
                if any(("challenge" in s) or (" 403" in s) or (" 429" in s) for s in api_status):
                    break
                try:
                    txt = (page.inner_text("body") or "").lower()
                except Exception:
                    txt = ""
                if any(k in txt for k in ("check your email", "verification code", "we sent you", "enter the code")):
                    sent = True
                    break
                if clicks > 0 and time.time() - clicked_at < 8:
                    time.sleep(0.25)
                    continue
                if clicks >= 5:
                    break
                try:
                    inp = page.locator("input#email, input[type=email]").first
                    if inp.count() == 0:
                        time.sleep(0.4)
                        continue
                    inp.click(timeout=5000)
                    inp.fill(email)
                    time.sleep(0.15)
                    btn = page.locator("button:has-text('Continue with email')").first
                    if btn.count() > 0 and btn.is_visible():
                        btn.click(timeout=5000)
                    else:
                        page.locator("button[type=submit]").first.click(timeout=5000)
                    clicks += 1
                    clicked_at = time.time()
                    log("submitted click", clicks)
                except Exception as e:
                    log("submit err:", str(e)[:140])
                time.sleep(0.3)
            if not sent and clicks == 0:
                finish({"ok": False, "error": "form email tidak ditemukan", "code": "no_form"})
                return
            if any("signups_disabled" in s for s in api_status):
                finish({"ok": False, "error": "signups_disabled", "code": "signups_disabled"})
                return
            blocked = [s for s in api_status if (" 403" in s) or ("challenge" in s) or (" 429" in s)]
            if blocked and not sent:
                finish({"ok": False, "error": " ".join(blocked[-2:]), "code": "challenge"})
                return

            # ---- 3. wait for magic link email
            emit("STAGE Menunggu email magic link…")
            link = poll_mailbox(local, dom, deadline, set())
            if not link:
                code = "challenge" if any("challenge" in s for s in api_status) else "no_mail"
                finish({"ok": False, "error": "magic link tidak datang (%s)" % "; ".join(api_status[-2:]), "code": code})
                return

            # ---- 4. open magic link
            emit("STAGE Membuka magic link…")
            magic_tries = 0

            def open_magic():
                nonlocal magic_tries
                magic_tries += 1
                try:
                    log("magic link open #%d:" % magic_tries, link.split("#")[0][:70])
                except Exception:
                    pass
                try:
                    page.goto(link, wait_until="domcontentloaded", timeout=20000)
                except Exception as e:
                    log("magic goto warn:", str(e)[:140])
                try:
                    hide_now()
                except Exception:
                    pass

            open_magic()
            magic_open_at = time.time()

            def claude_cookies():
                out = {}
                try:
                    for c in ctx.cookies(COOKIE_DOMAIN):
                        if c.get("name"):
                            out[c["name"]] = c.get("value") or ""
                except Exception:
                    pass
                return out

            logged_in = False
            last_state = 0.0
            direct_done = False
            try:
                import re as _re
                m_hash = _re.search(r"magic-link#([^:]+):([A-Za-z0-9_\-=]+)", link)
                magic_nonce = m_hash.group(1) if m_hash else ""
                magic_enc = m_hash.group(2) if m_hash else ""
            except Exception:
                magic_nonce, magic_enc = "", ""
            while time.time() < deadline:
                ck = claude_cookies()
                if ck.get("sessionKey"):
                    logged_in = True
                    break
                try:
                    purl = page.url
                    ptitle = page.title() or ""
                    pbody = (page.inner_text("body") or "").replace("\n", " ")
                    plow = pbody.lower()
                except Exception:
                    purl, ptitle, plow = "", "", ""
                if time.time() - last_state > 4:
                    last_state = time.time()
                    pend = [u.split("/")[-1][:45] for u, ts in list(pending_req.items()) if time.time() - ts > 3][:3]
                    try:
                        rstate = page.evaluate("document.readyState + ' s=' + document.scripts.length")
                    except Exception:
                        rstate = "?"
                    log("magic state:", purl[:95], "|", ptitle[:40], "|", plow[:60], "|", rstate, "| pend:", pend)
                    log("magic net:", net_log[-6:])
                if "loading" in plow[:70] and time.time() - magic_open_at > 12 and "dom_dumped" not in api_status:
                    api_status.append("dom_dumped")
                    try:
                        dmp = page.evaluate("(function(){var h=document.body?document.body.innerHTML:'';var ss=[].slice.call(document.scripts).map(function(s){return (s.src||'inline').split('/').slice(-2).join('/')});return JSON.stringify({html:h.slice(0,400),scripts:ss,nextdata:typeof window.__NEXT_DATA__,nextf:typeof window.__next_f,root:!!document.getElementById('__next')});})()")
                        log("magic dom:", dmp[:900])
                    except Exception as e:
                        log("magic dom err:", str(e)[:90])
                if False and (not direct_done) and magic_nonce and magic_enc and not any("verify_magic_link" in x for x in api_status) and time.time() - magic_open_at > 7:
                    direct_done = True
                    log("direct verify: mencoba POST verify_magic_link tanpa hcaptcha token")
                    try:
                        res = page.evaluate("""async (a) => {
                          const variants = [
                            {hcaptcha_mint_error: "gate_off"},
                            {hcaptcha_mint_error: "challenge_dismissed"},
                            {hcaptcha_mint_error: "timeout"},
                            {hcaptcha_mint_error: "widget_unmounted"}
                          ];
                          const out = [];
                          for (const att of variants) {
                            try {
                              const body = {
                                credentials: {method: "nonce", nonce: a.nonce, encoded_email_address: a.enc},
                                locale: "en-US",
                                referral_code: null,
                                join_token: null,
                                client_attestation: att,
                                source: "claude"
                              };
                              const r = await fetch("/api/auth/verify_magic_link", {
                                method: "POST",
                                headers: {"content-type": "application/json"},
                                credentials: "include",
                                body: JSON.stringify(body)
                              });
                              const txt = await r.text();
                              out.push({att: att, status: r.status, body: txt.slice(0, 260)});
                              if (r.status >= 200 && r.status < 300) break;
                            } catch (e) { out.push({att: att, err: String(e).slice(0,120)}); }
                          }
                          return out;
                        }""", {"nonce": magic_nonce, "enc": magic_enc})
                        for r1 in (res or []):
                            log("direct verify:", json.dumps(r1)[:300])
                    except Exception as e:
                        log("direct verify err:", str(e)[:160])
                # hCaptcha challenge drag-drop tampil -> tidak akan auto-mint, cepat gagal biar rotasi IP
                if time.time() - magic_open_at > 4 and not any("verify_magic_link" in x for x in api_status) and any("challenge/image_drag_drop" in x for x in net_log):
                    finish({"ok": False, "error": "hcaptcha challenge", "code": "challenge"})
                    return
                # gagal cepat: link tidak valid / verify 400 / proxy mati
                if ("verify this link" in plow) or ("couldn't verify" in plow) or ("couldn\u2019t verify" in plow):
                    finish({"ok": False, "error": "magic link gagal diverifikasi", "code": "challenge"})
                    return
                if any(s2.startswith("POST 400") and "verify_magic_link" in s2 for s2 in api_status):
                    finish({"ok": False, "error": "verify_magic_link ditolak", "code": "challenge"})
                    return
                if purl.startswith("chrome-error") or (purl.startswith("https://claude.ai/") and "loading" in plow[:70] and time.time() - magic_open_at > 25):
                    if magic_tries < 2:
                        log("magic retry: halaman belum termuat, coba buka ulang")
                        time.sleep(0.4)
                        open_magic()
                        magic_open_at = time.time()
                        time.sleep(0.15)
                        continue
                    finish({"ok": False, "error": "halaman magic link tidak termuat (proxy/WARP)", "code": "net"})
                    return
                try:
                    if "/onboarding" in page.url:
                        page.evaluate("""
                          (function(){
                            var want = ['skip for now','skip','continue','next','done','start chatting','finish','accept'];
                            var bs = [].slice.call(document.querySelectorAll('button, a')).filter(function(b){ return b.offsetParent !== null; });
                            for (var k = 0; k < want.length; k++) {
                              for (var i = 0; i < bs.length; i++) {
                                var t = (bs[i].innerText || '').trim().toLowerCase();
                                if (t === want[k] || t.indexOf(want[k]) === 0) { try { bs[i].click(); } catch(e){} return t; }
                              }
                            }
                            return '';
                          })();
                        """)
                except Exception:
                    pass
                time.sleep(0.2)
            if not logged_in:
                finish({"ok": False, "error": "sesi tidak terbentuk setelah verifikasi", "code": "no_session"})
                return

            # ---- 5. go to chat, finish onboarding, collect account info
            emit("STAGE Masuk ke chat…")
            try:
                page.goto("https://claude.ai/new", wait_until="domcontentloaded", timeout=25000)
                hide_now()
            except Exception as e:
                log("new goto warn:", str(e)[:120])
            try:
                page.wait_for_selector('div[contenteditable="true"]', timeout=1200)
            except Exception:
                time.sleep(0.2)

            ONBOARD_JS = """
            (function(){
              var want = ['continue for free','start chatting','skip for now','skip','continue','maybe later','not now',
                          'start','next','done','finish','get started','accept','confirm'];
              var bs = [].slice.call(document.querySelectorAll('button, a, [role="button"]'))
                .filter(function(b){ return b.offsetParent !== null && !b.disabled; });
              var low = function(b){ return (b.innerText || '').trim().replace(/\\s+/g, ' ').toLowerCase(); };
              for (var k = 0; k < want.length; k++) {
                for (var i = 0; i < bs.length; i++) {
                  var t = low(bs[i]);
                  if (t === want[k] || t.indexOf(want[k]) === 0) {
                    try { bs[i].click(); } catch(e){}
                    return t;
                  }
                }
              }
              // pilih plan gratis kalau ada
              for (var j = 0; j < bs.length; j++) { var t2 = low(bs[j]); if (t2.indexOf('free') >= 0) { try { bs[j].click(); } catch(e){} return t2; } }
              return '';
            })();
            """
            end_onb = time.time() + 4
            last_click = 0.0
            while time.time() < end_onb:
                try:
                    has_comp = page.locator('div[contenteditable="true"]').count() > 0
                except Exception:
                    has_comp = False
                if has_comp and "/onboarding" not in page.url:
                    break
                if time.time() - last_click > 1.0:
                    try:
                        clicked_txt = page.evaluate(ONBOARD_JS)
                    except Exception as e:
                        clicked_txt = "err " + str(e)[:80]
                    if clicked_txt:
                        last_click = time.time()
                        log("onboarding click:", clicked_txt)
                    else:
                        time.sleep(0.25)
                else:
                    time.sleep(0.25)
            try:
                page.goto("https://claude.ai/new", wait_until="domcontentloaded", timeout=20000)
                hide_now()
            except Exception:
                pass
            try:
                page.wait_for_selector('div[contenteditable="true"]', timeout=800)
            except Exception:
                pass

            account = {}
            try:
                raw = page.evaluate("""async () => {
                  try {
                    const r = await fetch('/api/account', {credentials:'include', headers:{'Accept':'application/json'}});
                    return await r.text();
                  } catch (e) { return JSON.stringify({error:String(e)}); }
                }""")
                account = json.loads(raw or "{}")
            except Exception as e:
                log("account err", str(e)[:120])

            ck = claude_cookies()
            org = ck.get("lastActiveOrg") or ""
            if not org:
                try:
                    raw = page.evaluate("""async () => {
                      try {
                        const r = await fetch('/api/organizations', {credentials:'include', headers:{'Accept':'application/json'}});
                        return await r.text();
                      } catch (e) { return '[]'; }
                    }""")
                    arr = json.loads(raw or "[]")
                    if isinstance(arr, list) and arr:
                        org = arr[0].get("uuid", "") or ""
                except Exception:
                    org = ""

            if not ck.get("sessionKey"):
                finish({"ok": False, "error": "cookie sessionKey tidak ditemukan", "code": "no_cookie"})
                return
            if org and "lastActiveOrg" not in ck:
                ck["lastActiveOrg"] = org

            try:
                ua = page.evaluate("navigator.userAgent") or ""
            except Exception:
                ua = ""
            finish({
                "ok": True,
                "ua": ua,
                "email": account.get("email_address") or account.get("email") or email,
                "account_uuid": account.get("uuid") or "",
                "org_uuid": org or "",
                "cookies": ck,
            })
    except Exception as e:
        log("fatal", repr(e))
        finish({"ok": False, "error": str(e)[:300], "code": "fatal"})
    finally:
        try:
            if ctx is not None:
                ctx.close()
        except Exception:
            pass
        shutil.rmtree(profile, ignore_errors=True)


if __name__ == "__main__":
    main()
