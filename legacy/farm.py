#!/usr/bin/env python3
"""Farm Claude.ai accounts using Noopmail temp email + Brave (patchright).

Usage: python3 farm.py [count]
Saves accounts into accounts.json (via switcher.add_account) and prints progress.
"""
import json
import os
import random
import re
import string
import sys
import time
from pathlib import Path

import curl_cffi.requests as cr
from patchright.sync_api import sync_playwright

sys.path.insert(0, str(Path(__file__).resolve().parent))
import switcher

ROOT = Path(__file__).resolve().parent
PROFILES = ROOT / "profiles"
PROFILES.mkdir(exist_ok=True)
NOOP = "https://noopmail.org/api"
BRAVE = "/opt/brave-bin/brave"
FARM_NAMES = ["Alex", "Raka", "Bima", "Nadia", "Sari", "Kevin", "Dewi", "Fajar", "Intan", "Rizky",
              "Dimas", "Ayu", "Bagas", "Citra", "Hendra", "Maya", "Putri", "Yoga", "Tari", "Arif"]

for k in ("http_proxy", "https_proxy", "HTTP_PROXY", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"):
    os.environ.pop(k, None)
http = cr.Session(impersonate="chrome124", trust_env=False)


def log(*a):
    print(time.strftime("%H:%M:%S"), *a, flush=True)


def new_email():
    dom = None
    for _ in range(12):
        d = http.get(f"{NOOP}/rd", timeout=15).json().get("dm")
        if d and d != "noopmail.com":
            dom = d
            break
    if not dom:
        dom = "tocuda.cloud"
    local = "cl" + "".join(random.choices(string.ascii_lowercase + string.digits, k=9))
    return local, dom, f"{local}@{dom}"


def wait_magic_link(local, dom, timeout=90):
    t0 = time.time()
    seen = set()
    while time.time() - t0 < timeout:
        try:
            msgs = http.post(f"{NOOP}/c", json={"e": local, "d": dom}, timeout=15).json()
        except Exception:
            msgs = []
        if isinstance(msgs, list):
            for m in msgs:
                mid = m.get("id")
                if not mid or mid in seen:
                    continue
                seen.add(mid)
                try:
                    d = http.get(f"{NOOP}/i/{mid}", timeout=15).json()
                except Exception:
                    continue
                blob = (d.get("html") or "") + " " + (d.get("text") or "") + " " + (d.get("subject") or "")
                blob = blob.replace("&amp;", "&")
                link = re.search(r"https://claude\.ai/magic-link#[^\s\"'<>\\]+", blob)
                if link:
                    return link.group(0), d
                # 6-digit fallback code
                code = re.search(r"(?<!\d)(\d{6})(?!\d)", (d.get("text") or ""))
                if code and "claude" in (d.get("from") or "").lower():
                    return None, d
        time.sleep(1.5)
    return None, None


def farm_one(idx, total):
    local, dom, email = new_email()
    log(f"[{idx}/{total}] email={email}")
    profile = PROFILES / f"p_{local}"
    with sync_playwright() as p:
        ctx = p.chromium.launch_persistent_context(
            str(profile), executable_path=BRAVE, headless=False,
            args=["--no-sandbox", "--disable-blink-features=AutomationControlled", "--no-first-run", "--no-default-browser-check", "--class=claude-farm"],
            viewport={"width": 1280, "height": 900}, locale="en-US", timezone_id="Asia/Jakarta",
        )
        pg = ctx.pages[0] if ctx.pages else ctx.new_page()
        pg.set_default_timeout(20000)
        pg.goto("https://claude.ai/login", timeout=60000, wait_until="domcontentloaded")
        pg.wait_for_selector("#email", timeout=30000)
        time.sleep(1.5)
        if pg.locator('button:has-text("Reject all cookies")').count():
            try:
                pg.locator('button:has-text("Reject all cookies")').first.click(timeout=3000)
            except Exception:
                pass
        inp = pg.locator("#email")
        inp.click()
        inp.type(email, delay=40)
        time.sleep(0.8)
        clicked = False
        for b in pg.locator("button").all():
            try:
                t = b.inner_text().strip().lower()
            except Exception:
                continue
            if "continue with email" in t:
                b.click()
                clicked = True
                break
        if not clicked:
            inp.press("Enter")
        log("sent magic link request" if clicked else "pressed enter")
        link, mail = wait_magic_link(local, dom, timeout=70)
        if not link:
            log("NO magic link received")
            return None
        log("magic link ok:", link[:70] + "...")
        pg.goto(link, timeout=60000, wait_until="domcontentloaded")
        # wait for setup page
        for _ in range(20):
            time.sleep(1)
            body = pg.inner_text("body")
            if "Create account" in body or "create your account" in body.lower():
                break
        if "Create account" in pg.inner_text("body"):
            cbs = pg.locator('input[type="checkbox"]')
            if cbs.count():
                try:
                    cbs.first.check(timeout=3000)
                except Exception:
                    pass
            time.sleep(0.8)
            btn = pg.locator('button:has-text("Create account")')
            if btn.count():
                btn.first.click()
                time.sleep(6)
        # onboarding: personal use -> skip setup -> random name
        try:
            if pg.locator('button:has-text("For personal use")').count():
                pg.locator('button:has-text("For personal use")').first.click()
                time.sleep(3)
            chosen = random.choice(FARM_NAMES)
            for _step in range(8):
                body_txt = pg.inner_text("body").lower()
                inp2 = pg.locator('input[type="text"], input:not([type])')
                if inp2.count() and ("name" in body_txt and ("your name" in body_txt or "what should" in body_txt or "call you" in body_txt or "full name" in body_txt)):
                    try:
                        inp2.first.click(timeout=3000)
                        inp2.first.fill(chosen, timeout=3000)
                        time.sleep(0.7)
                        b = pg.locator('button:has-text("Continue")')
                        if b.count():
                            b.first.click(timeout=4000)
                            log("onboarding name:", chosen)
                            time.sleep(2.5)
                            continue
                    except Exception:
                        pass
                clicked = False
                for label in ["Use Claude for free", "Skip setup", "Skip for now", "Maybe later", "Skip", "Continue", "Next", "Get started"]:
                    b = pg.locator(f'button:has-text("{label}")')
                    if b.count():
                        try:
                            if b.first.is_visible():
                                b.first.click(timeout=4000)
                                clicked = True
                                time.sleep(2.2)
                                break
                        except Exception:
                            pass
                if not clicked:
                    break
        except Exception as e:
            log("onboarding warn:", repr(e)[:120])
        # wait for logged-in state
        for _ in range(20):
            time.sleep(1)
            ck = {c["name"]: c["value"] for c in ctx.cookies() if "claude" in c["domain"]}
            if ck.get("sessionKey"):
                break
        ck = {c["name"]: c["value"] for c in ctx.cookies() if "claude" in c["domain"]}
        log("cookies:", len(ck), "sessionKey:", "yes" if ck.get("sessionKey") else "NO")
        if not ck.get("sessionKey"):
            pg.screenshot(path=str(ROOT / f"farm_fail_{local}.png"))
            ctx.close()
            return None
        # verify & get account info
        info = switcher.fetch_account_info(ck)
        if not info:
            log("account info check failed")
            ctx.close()
            return None
        rec = switcher.add_account(info["email"], ck, info["account_uuid"], info["org_uuid"], status="ready")
        log(f"ADDED account={info['email']} id={rec['id']} org={info['org_uuid'][:8]}")
        ctx.close()
        return rec


def main():
    n = int(sys.argv[1]) if len(sys.argv) > 1 else 1
    switcher.ensure_farm_rule()
    ok = 0
    for i in range(1, n + 1):
        try:
            if farm_one(i, n):
                ok += 1
        except Exception as e:
            log("ERR", repr(e)[:250])
        if i < n:
            time.sleep(5)
    log(f"farm done: {ok}/{n}")


if __name__ == "__main__":
    main()
