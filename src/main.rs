mod db;
mod net;
mod store;
mod tools;

use gtk::gio;
use gtk::glib;
use glib::translate::ToGlibPtr;
use gtk::prelude::*;
use gtk::{Application, ApplicationWindow, OffscreenWindow};
use javascriptcore::ValueExt;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use store::{Account, Memory, Settings, Store};
use webkit2gtk::{
    CookieAcceptPolicy, CookieManager, CookieManagerExt, CookiePersistentStorage, LoadEvent, UserContentInjectedFrames, UserContentManager,
    SettingsExt, UserContentManagerExt, UserScript, UserScriptInjectionTime, UserStyleLevel, UserStyleSheet,
    WebContext, WebView, WebViewExt, WebViewExtManual, WebsiteDataManager, WebsiteDataManagerExt,
};

const LIMIT_COOLDOWN_SECS: u64 = 5 * 3600;

const BOOT_URL: &str = "data:text/html;charset=utf-8,%3C!doctype%20html%3E%3Chtml%3E%3Chead%3E%3Cmeta%20charset%3Dutf-8%3E%3Ctitle%3EClaude%3C/title%3E%3C/head%3E%3Cbody%20style%3D%22margin%3A0%3Bbackground%3A%231a1917%22%3E%3C/body%3E%3C/html%3E";

fn log(msg: &str) {
    eprintln!("[claude-rust] {msg}");
}

fn eval(view: &WebView, js: String) {
    view.evaluate_javascript(&js, None, None, None::<&gio::Cancellable>, |_res| {});
}

#[derive(Clone, Debug, Default)]
struct ActiveState {
    logged_in: bool,
    email: String,
    account_uuid: String,
    org_uuid: String,
    account_id: String,
}

#[derive(Clone, Debug)]
struct LoginState {
    email: String,
    local: String,
    domain: String,
}

#[derive(Clone, Debug, Default)]
enum CaptureJob {
    #[default]
    None,
    Switch {
        target_id: String,
        kind: String,
    },
    Farm { activate: bool },
    Manual,
}

#[derive(Clone, Debug)]
struct PendingSwitch {
    target_id: String,
    kind: String,
    continued: bool,
    cookies: BTreeMap<String, String>,
    email: String,
    account_uuid: String,
    org_uuid: String,
    from_worker: bool,
}

enum DbReq {
    List {
        req_id: u64,
        q: String,
        account: String,
        since: String,
        offset: i64,
        limit: i64,
    },
    Detail {
        req_id: u64,
        conversation_id: String,
        limit: i64,
        tail: bool,
    },
    Capture {
        account_id: String,
        email: String,
        uuid: String,
        name: String,
        updated_at: String,
        transcript: String,
        messages: Vec<(String, String)>,
        storage_json: String,
    },
    SyncProfiles {
        accounts: Vec<Account>,
    },
    Handoff {
        req_id: u64,
        input: db::HandoffInput,
    },
    Bulk {
        req_id: u64,
        input: db::BulkInput,
    },
    SyncBatch {
        req_id: u64,
        account_id: String,
        email: String,
        items: Vec<Value>,
    },
    Catalog {
        req_id: u64,
        limit: i64,
    },
    Resolve {
        req_id: u64,
        client_id: String,
        index: Option<i64>,
        query: String,
        max_messages: usize,
        handoff: bool,
    },
    LinkSession {
        req_id: u64,
        old_account_id: String,
        old_email: String,
        old_uuid: String,
        new_account_id: String,
        new_email: String,
        new_uuid: String,
    },
}

static NEXT_REQ: AtomicU64 = AtomicU64::new(1);
fn next_req_id() -> u64 {
    NEXT_REQ.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Debug, Default)]
enum WorkerJob {
    #[default]
    None,
    Farm {
        activate: bool,
    },
    Switch {
        target_id: String,
        kind: String,
        email: String,
        continued: bool,
    },
}

struct AppFlags {
    switching: bool,
    farming: bool,
    memory_capturing: bool,
    autologin: bool,
    autologin_last: Option<String>,
    switch_last: Option<Value>,
    login: Option<LoginState>,
    login_seq: u64,
    cancel: Arc<AtomicBool>,
    login_status: String,
    login_target: String,
    login_started: Option<Instant>,
    force_new: bool,
    last_login_trigger: Option<Instant>,
    last_limit: Option<Instant>,
    capture_job: CaptureJob,
    capture_started: Option<Instant>,
    tried_ids: Vec<String>,
    last_auto_try: Option<String>,
    farm_activate: bool,
    farm_batch: u32,
    boot_log: Vec<String>,
    warp_status: String,
    warp_rotating: bool,
    main_login: bool,
    farm_attempts: u32,
    farm_attempt_no: u32,
    farm_steps: Vec<Value>,
    worker_cookie_pending: bool,
    worker_job: WorkerJob,
    worker_started: Option<Instant>,
    ever_chat: bool,
    startup_at: Option<Instant>,
    test_stage: u8,
    pending_switch: Option<PendingSwitch>,
    switch_started: Option<Instant>,
    handoff_started: Option<Instant>,
    cf_refreshing: bool,
    cf_last_refresh: Option<Instant>,
}

impl Default for AppFlags {
    fn default() -> Self {
        AppFlags {
            switching: false,
            farming: false,
            memory_capturing: false,
            autologin: false,
            autologin_last: None,
            switch_last: None,
            login: None,
            login_seq: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            login_status: String::new(),
            login_target: String::new(),
            login_started: None,
            force_new: false,
            last_login_trigger: None,
            last_limit: None,
            capture_job: CaptureJob::None,
            capture_started: None,
            tried_ids: Vec::new(),
            last_auto_try: None,
            farm_activate: false,
            farm_batch: 0,
            boot_log: Vec::new(),
            warp_status: "checking".to_string(),
            warp_rotating: false,
            main_login: false,
            farm_attempts: 0,
            farm_attempt_no: 0,
            farm_steps: Vec::new(),
            worker_cookie_pending: false,
            worker_job: WorkerJob::None,
            worker_started: None,
            ever_chat: false,
            startup_at: None,
            test_stage: 0,
            pending_switch: None,
            switch_started: None,
            handoff_started: None,
            cf_refreshing: false,
            cf_last_refresh: None,
        }
    }
}

enum Ev {
    EmailReady {
        seq: u64,
        local: String,
        domain: String,
        email: String,
    },
    EmailFailed {
        seq: u64,
        err: String,
    },
    MailStatus {
        seq: u64,
        text: String,
    },
    MailLink {
        seq: u64,
        link: String,
    },
    MailCode {
        seq: u64,
        code: String,
    },
    MailError {
        seq: u64,
        err: String,
    },
    Cookies(BTreeMap<String, String>),
    StartupCookies(BTreeMap<String, String>),
    WorkerCookies {
        cookies: BTreeMap<String, String>,
        email: String,
        account_uuid: String,
        org_uuid: String,
    },
    WarpStatus(String),
    WarpRotateDone(bool),
    NetFail {
        seq: u64,
        email: String,
        status: u16,
        body: String,
    },
    FirstLoginStage {
        seq: u64,
        text: String,
    },
    FirstLoginDone {
        seq: u64,
        email: String,
        ok: bool,
        cookies: BTreeMap<String, String>,
        account_uuid: String,
        org_uuid: String,
        err: String,
        code: String,
        ua: String,
    },
    CfRefreshDone {
        ok: bool,
        cookies: BTreeMap<String, String>,
        ua: String,
        err: String,
    },
    DbSessions {
        req_id: u64,
        rows: Value,
        total: i64,
        took_ms: u64,
        error: String,
    },
    DbDetail {
        req_id: u64,
        conversation_id: String,
        messages: Value,
        took_ms: u64,
        error: String,
    },
    DbHandoff {
        req_id: u64,
        payload: Value,
        took_ms: u64,
        error: String,
    },
    DbBulk {
        req_id: u64,
        payload: Value,
        took_ms: u64,
        error: String,
    },
    DbCapture {
        conversation_id: String,
        inserted: usize,
        took_ms: u64,
        catalog: Value,
    },
    DbSyncBatch {
        req_id: u64,
        conversations: usize,
        inserted: usize,
        catalog: Value,
        took_ms: u64,
        error: String,
    },
    DbCatalog {
        req_id: u64,
        catalog: Value,
        took_ms: u64,
        error: String,
    },
    DbResolve {
        req_id: u64,
        client_id: String,
        payload: Value,
        took_ms: u64,
        error: String,
    },
}

struct AppState {
    store: Store,
    accounts: Vec<Account>,
    settings: Settings,
    memory: Memory,
    active: ActiveState,
    flags: AppFlags,
    view: WebView,
    cm: CookieManager,
    farm_view: WebView,
    farm_cm: CookieManager,
    #[allow(dead_code)]
    farm_window: OffscreenWindow,
    tx: Sender<Ev>,
    memory_dirty: bool,
    last_state_json: String,
    last_good_cf: BTreeMap<String, String>,
    native_ua: String,
    recipe: Vec<Value>,
    page_challenge: bool,
    startup_done: bool,
    last_page_log: String,
    last_worker_log: String,
    db_tx: Option<Sender<DbReq>>,
    detail_cache: std::collections::HashMap<String, (Value, Instant)>,
    detail_order: VecDeque<String>,
    catalog_json: Value,
}

impl AppState {
    fn store_path_cf(&self) -> PathBuf {
        self.store.root.join("cf_cookies.json")
    }
}

// --------------------------------------------------------------- cookie helpers

fn export_cookies(cm: &CookieManager, tx: Sender<Ev>, startup: bool) {
    let out = Arc::new(std::sync::Mutex::new(BTreeMap::<String, String>::new()));
    let remaining = Arc::new(std::sync::Mutex::new(2usize));
    for uri in ["https://claude.ai/", "https://claude.ai"] {
        let out_c = out.clone();
        let rem_c = remaining.clone();
        let tx_c = tx.clone();
        cm.cookies(uri, None::<&gio::Cancellable>, move |res| {
            if let Ok(list) = res {
                let mut m = out_c.lock().unwrap();
                for mut c in list {
                    let name = c.name().map(|s| s.to_string()).unwrap_or_default();
                    let value = c.value().map(|s| s.to_string()).unwrap_or_default();
                    let domain = c.domain().map(|s| s.to_string()).unwrap_or_default();
                    if !name.is_empty() && domain.contains("claude.ai") {
                        m.insert(name, value);
                    }
                }
            }
            let done = {
                let mut r = rem_c.lock().unwrap();
                *r = r.saturating_sub(1);
                *r == 0
            };
            if done {
                let cookies = out_c.lock().unwrap().clone();
                if startup {
                    let _ = tx_c.send(Ev::StartupCookies(cookies));
                } else {
                    let _ = tx_c.send(Ev::Cookies(cookies));
                }
            }
        });
    }
}

fn export_worker_cookies(
    cm: CookieManager,
    tx: Sender<Ev>,
    email: String,
    account_uuid: String,
    org_uuid: String,
) {
    let out = Arc::new(std::sync::Mutex::new(BTreeMap::<String, String>::new()));
    let remaining = Arc::new(std::sync::Mutex::new(2usize));
    for uri in ["https://claude.ai/", "https://claude.ai"] {
        let out_c = out.clone();
        let rem_c = remaining.clone();
        let tx_c = tx.clone();
        let e = email.clone();
        let a = account_uuid.clone();
        let o = org_uuid.clone();
        cm.cookies(uri, None::<&gio::Cancellable>, move |res| {
            if let Ok(list) = res {
                let mut m = out_c.lock().unwrap();
                for mut c in list {
                    let name = c.name().map(|s| s.to_string()).unwrap_or_default();
                    let value = c.value().map(|s| s.to_string()).unwrap_or_default();
                    let domain = c.domain().map(|s| s.to_string()).unwrap_or_default();
                    if !name.is_empty() && domain.contains("claude.ai") {
                        m.insert(name, value);
                    }
                }
            }
            let done = {
                let mut r = rem_c.lock().unwrap();
                *r = r.saturating_sub(1);
                *r == 0
            };
            if done {
                let cookies = out_c.lock().unwrap().clone();
                let _ = tx_c.send(Ev::WorkerCookies {
                    cookies,
                    email: e.clone(),
                    account_uuid: a.clone(),
                    org_uuid: o.clone(),
                });
            }
        });
    }
}

fn worker_target_email(st: &AppState) -> String {
    match &st.flags.worker_job {
        WorkerJob::Switch { email, .. } => email.clone(),
        _ => st
            .flags
            .login
            .as_ref()
            .map(|l| l.email.clone())
            .unwrap_or_default(),
    }
}

fn push_worker_context(st: &AppState) {
    let js = match &st.flags.worker_job {
        WorkerJob::Switch { email, .. } => format!(
            "window.__crWorkerSetMode && window.__crWorkerSetMode('switch', {});",
            json!(email)
        ),
        _ => "window.__crWorkerSetMode && window.__crWorkerSetMode('farm');".to_string(),
    };
    eval(&st.farm_view, js);
    let email = worker_target_email(st);
    if !email.is_empty() {
        eval(
            &st.farm_view,
            format!(
                "window.__crWorkerSetEmail && window.__crWorkerSetEmail({});",
                json!(email)
            ),
        );
    }
}

static APPLY_GEN: AtomicU64 = AtomicU64::new(0);

fn apply_cookies_and_load(
    cm: &CookieManager,
    view: &WebView,
    cookies: BTreeMap<String, String>,
    org: &str,
    url: &'static str,
) {
    // Hard reset: abort old navigation (which may still be emitting logout
    // Set-Cookie deletions), park on about:blank, then delete every existing
    // claude.ai cookie one-by-one (awaiting each callback) before adding the
    // target account's cookies and navigating.
    let gen = APPLY_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    view.stop_loading();
    view.load_uri("about:blank");
    let cm = cm.clone();
    let view = view.clone();
    let org = org.to_string();
    let cookies = cookies;
    glib::timeout_add_local_once(Duration::from_millis(220), move || {
        if APPLY_GEN.load(Ordering::SeqCst) != gen {
            return;
        }
        view.stop_loading();
        let cm2 = cm.clone();
        let view2 = view.clone();
        let org2 = org.clone();
        let cookies2 = cookies.clone();
        cm.cookies("https://claude.ai/", None::<&gio::Cancellable>, move |res| {
            if APPLY_GEN.load(Ordering::SeqCst) != gen {
                return;
            }
            let existing_raw: Vec<soup::Cookie> = match res {
                Ok(list) => list,
                Err(_) => Vec::new(),
            };
            let mut seen = std::collections::HashSet::new();
            let mut existing: Vec<soup::Cookie> = Vec::new();
            for mut c in existing_raw {
                let key = (
                    c.name().map(|s| s.to_string()).unwrap_or_default(),
                    c.domain().map(|s| s.to_string()).unwrap_or_default(),
                    c.path().map(|s| s.to_string()).unwrap_or_default(),
                );
                if seen.insert(key) {
                    existing.push(c);
                }
            }
            let mut q: VecDeque<(String, String)> = VecDeque::new();
            for (k, v) in cookies2.into_iter() {
                if !v.is_empty() {
                    q.push_back((k, v));
                }
            }
            if !org2.is_empty() && !q.iter().any(|(k, _)| k == "lastActiveOrg") {
                q.push_back(("lastActiveOrg".to_string(), org2));
            }
            log(&format!("cookie reset: deleting {} existing, then adding {}", existing.len(), q.len()));
            delete_cookie_next(cm2, view2, existing, q, url);
        });
    });
}

fn apply_cookies_fast(
    cm: &CookieManager,
    view: &WebView,
    cookies: BTreeMap<String, String>,
    org: &str,
    url: &'static str,
) {
    // Jalur cepat startup: jangan hapus cookie lama satu-per-satu (lambat),
    // langsung add/replace cookie sesi lalu load URL.
    let gen = APPLY_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    view.stop_loading();
    let cm = cm.clone();
    let view = view.clone();
    let org = org.to_string();
    let cookies = cookies;
    glib::timeout_add_local_once(Duration::from_millis(5), move || {
        if APPLY_GEN.load(Ordering::SeqCst) != gen {
            return;
        }
        let mut q: VecDeque<(String, String)> = VecDeque::new();
        for (k, v) in cookies.into_iter() {
            if !v.is_empty() {
                q.push_back((k, v));
            }
        }
        if !org.is_empty() && !q.iter().any(|(k, _)| k == "lastActiveOrg") {
            q.push_back(("lastActiveOrg".to_string(), org));
        }
        log(&format!("cookie fast: adding {}", q.len()));
        add_cookie_next(cm, view, Rc::new(RefCell::new(q)), url);
    });
}

fn delete_cookie_next(
    cm: CookieManager,
    view: WebView,
    mut existing: Vec<soup::Cookie>,
    queue: VecDeque<(String, String)>,
    url: &'static str,
) {
    match existing.pop() {
        Some(mut c) => {
            let cm2 = cm.clone();
            let view2 = view.clone();
            cm.delete_cookie(&mut c, None::<&gio::Cancellable>, move |_res| {
                delete_cookie_next(cm2, view2, existing, queue, url);
            });
        }
        None => {
            add_cookie_next(cm, view, Rc::new(RefCell::new(queue)), url);
        }
    }
}

fn add_cookie_next(
    cm: CookieManager,
    view: WebView,
    queue: Rc<RefCell<VecDeque<(String, String)>>>,
    url: &'static str,
) {
    let item = { queue.borrow_mut().pop_front() };
    match item {
        Some((name, value)) => {
            let host_only = name.starts_with("__Host-") || name.starts_with("__Secure-");
            let domain = if host_only { "claude.ai" } else { ".claude.ai" };
            let http_only = matches!(
                name.as_str(),
                "sessionKey"
                    | "cf_clearance"
                    | "__cf_bm"
                    | "__Host-Http-ant_t4"
                    | "sessionKeyLC"
                    | "__Secure-next-auth.session-token"
            );
            let mut c = soup::Cookie::new(&name, &value, domain, "/", 2592000);
            c.set_http_only(http_only);
            c.set_secure(true);
            let cm2 = cm.clone();
            let view2 = view.clone();
            let q2 = queue.clone();
            let name_log = name.clone();
            cm.add_cookie(&mut c, None::<&gio::Cancellable>, move |res| {
                if let Err(e) = res {
                    log(&format!("add_cookie {name_log} failed: {e}"));
                }
                add_cookie_next(cm2, view2, q2, url);
            });
        }
        None => {
            view.load_uri(url);
        }
    }
}

type HotDone = Rc<RefCell<Option<Box<dyn FnMut()>>>>;

fn apply_cookies_hot(
    cm: &CookieManager,
    cookies: BTreeMap<String, String>,
    org: &str,
    done: HotDone,
) {
    // Hot swap ala Antigravity: ganti cookie auth langsung di CookieManager tanpa
    // load_uri / reload. Cookie CF tetap dipertahankan (dari target/last_good_cf).
    let gen = APPLY_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let cm = cm.clone();
    let org = org.to_string();
    let mut target = cookies;
    if !org.is_empty() && !target.contains_key("lastActiveOrg") {
        target.insert("lastActiveOrg".to_string(), org);
    }
    glib::timeout_add_local_once(Duration::from_millis(5), move || {
        if APPLY_GEN.load(Ordering::SeqCst) != gen {
            return;
        }
        let cm2 = cm.clone();
        let done2 = done.clone();
        cm.cookies("https://claude.ai/", None::<&gio::Cancellable>, move |res| {
            if APPLY_GEN.load(Ordering::SeqCst) != gen {
                return;
            }
            let stale_names = [
                "sessionKey",
                "sessionKeyLC",
                "sessionKeyV3",
                "sessionKeyV3LC",
                "lastActiveOrg",
                "routingHint",
                "__ssid",
                "ion-vk",
                "activitySessionId",
                "activitySessionIdV2",
                "CH-prefetch",
                "CH-exp",
                "__Secure-next-auth.session-token",
            ];
            let mut to_delete: Vec<soup::Cookie> = Vec::new();
            if let Ok(list) = res {
                for mut c in list {
                    let name = c.name().map(|s| s.to_string()).unwrap_or_default();
                    let domain = c.domain().map(|s| s.to_string()).unwrap_or_default();
                    if domain.contains("claude.ai") && stale_names.contains(&name.as_str()) {
                        to_delete.push(c);
                    }
                }
            }
            let mut q: VecDeque<(String, String)> = VecDeque::new();
            for (k, v) in target.into_iter() {
                if !v.is_empty() {
                    q.push_back((k, v));
                }
            }
            log(&format!(
                "cookie hot: delete {} auth lama, add {} cookie target",
                to_delete.len(),
                q.len()
            ));
            delete_cookie_next_hot(cm2, to_delete, q, done2);
        });
    });
}

fn delete_cookie_next_hot(
    cm: CookieManager,
    mut existing: Vec<soup::Cookie>,
    queue: VecDeque<(String, String)>,
    done: HotDone,
) {
    match existing.pop() {
        Some(mut c) => {
            let cm2 = cm.clone();
            cm.delete_cookie(&mut c, None::<&gio::Cancellable>, move |_res| {
                delete_cookie_next_hot(cm2, existing, queue, done);
            });
        }
        None => add_cookie_next_hot(cm, Rc::new(RefCell::new(queue)), done),
    }
}

fn add_cookie_next_hot(
    cm: CookieManager,
    queue: Rc<RefCell<VecDeque<(String, String)>>>,
    done: HotDone,
) {
    let item = { queue.borrow_mut().pop_front() };
    match item {
        Some((name, value)) => {
            let host_only = name.starts_with("__Host-") || name.starts_with("__Secure-");
            let domain = if host_only { "claude.ai" } else { ".claude.ai" };
            let http_only = matches!(
                name.as_str(),
                "sessionKey"
                    | "cf_clearance"
                    | "__cf_bm"
                    | "__Host-Http-ant_t4"
                    | "sessionKeyLC"
                    | "__Secure-next-auth.session-token"
            );
            let mut c = soup::Cookie::new(&name, &value, domain, "/", 2592000);
            c.set_http_only(http_only);
            c.set_secure(true);
            let cm2 = cm.clone();
            let q2 = queue.clone();
            let done2 = done.clone();
            let name_log = name.clone();
            cm.add_cookie(&mut c, None::<&gio::Cancellable>, move |res| {
                if let Err(e) = res {
                    log(&format!("hot add_cookie {name_log} failed: {e}"));
                }
                add_cookie_next_hot(cm2, q2, done2);
            });
        }
        None => {
            if let Some(mut f) = done.borrow_mut().take() {
                f();
            }
        }
    }
}

// --------------------------------------------------------------- renderer state

fn build_state(st: &AppState) -> Value {
    let accs: Vec<Value> = st
        .accounts
        .iter()
        .map(|a| {
            let tail = a
                .cookies
                .get("sessionKey")
                .map(|s| {
                    let n = s.len();
                    if n > 6 {
                        s[n - 6..].to_string()
                    } else {
                        s.clone()
                    }
                })
                .unwrap_or_default();
            let now_ep = store::now_epoch();
            let reset_at = a
                .limit_reset_at
                .or_else(|| a.limited_at.map(|t| t.saturating_add(LIMIT_COOLDOWN_SECS)));
            let usage_5h = if a.usage_window > 0 && now_ep.saturating_sub(a.usage_window) < LIMIT_COOLDOWN_SECS {
                a.usage_5h
            } else {
                0
            };
            json!({
                "id": a.id,
                "email": a.email,
                "status": a.status,
                "added_at": a.added_at,
                "last_used": a.last_used,
                "last_limited": a.last_limited,
                "org_uuid": a.org_uuid,
                "account_uuid": a.account_uuid,
                "session_tail": tail,
                "is_active": st.active.logged_in && a.email == st.active.email,
                "limited_at": a.limited_at,
                "limit_reset_at": reset_at,
                "usage_5h": usage_5h,
                "usage_window": a.usage_window,
            })
        })
        .collect();
    let login_target = st
        .flags
        .login
        .as_ref()
        .map(|l| l.email.clone())
        .unwrap_or_default();
    let (switch_target, worker_mode) = match &st.flags.worker_job {
        WorkerJob::Switch { email, .. } => (email.clone(), "switch"),
        WorkerJob::Farm { .. } => (String::new(), "farm"),
        WorkerJob::None => (String::new(), ""),
    };
    json!({
        "active": {
            "logged_in": st.active.logged_in,
            "email": st.active.email,
            "account_uuid": st.active.account_uuid,
            "org_uuid": st.active.org_uuid,
            "account_id": st.active.account_id,
        },
        "accounts": accs,
        "settings": st.settings,
        "switching": st.flags.switching,
        "farm_running": st.flags.farming,
        "startup_done": st.startup_done,
        "farm_queue": st.flags.farm_batch,
        "farm_attempt": st.flags.farm_attempt_no,
        "farm_steps": st.flags.farm_steps,
        "boot_log": st.flags.boot_log,
        "warp": st.flags.warp_status,
        "memory_capturing": st.flags.memory_capturing,
        "autologin": st.flags.autologin,
        "autologin_last": st.flags.autologin_last,
        "switch_last": st.flags.switch_last,
        "login_target": login_target,
        "helper_login": st.flags.main_login || st.flags.farming,
        "login_status": st.flags.login_status,
        "switch_target": switch_target,
        "worker_mode": worker_mode,
        "ever_chat": st.flags.ever_chat,
        "memory": {
            "available": !st.memory.transcript.is_empty(),
            "chars": st.memory.chars,
            "saved_at": st.memory.saved_at,
            "from_email": st.memory.from_email,
        },
        "recipe": if !st.active.logged_in || st.page_challenge { st.recipe.clone() } else { Vec::new() },
    })
}

fn push_state(st: &mut AppState) {
    let val = build_state(st);
    let js = format!("window.__crUpdate && window.__crUpdate({});", val);
    if js != st.last_state_json {
        st.last_state_json = js.clone();
        eval(&st.view, js);
    }
    if st.memory_dirty {
        st.memory_dirty = false;
        let mval = json!({
            "enabled": st.settings.memory,
            "transcript": st.memory.transcript.clone(),
            "chars": st.memory.chars,
            "updated_at": st.memory.saved_at,
            "saved_at": st.memory.saved_at,
            "from_email": st.memory.from_email,
        });
        let js = format!("window.__crSetMemory && window.__crSetMemory({});", mval);
        eval(&st.view, js);
    }
}

fn push_result(st: &AppState, val: Value) {
    let js = format!("window.__crResult && window.__crResult({});", val);
    eval(&st.view, js);
}

// --------------------------------------------------------------- core flows

fn clear_login_fields(st: &mut AppState) {
    st.flags.login_seq += 1;
    st.flags.cancel.store(true, Ordering::Relaxed);
    st.flags.cancel = Arc::new(AtomicBool::new(false));
    st.flags.login = None;
    st.flags.login_target.clear();
    st.flags.login_status.clear();
    st.flags.login_started = None;
    st.flags.force_new = false;
    st.flags.main_login = false;
    eval(
        &st.view,
        "window.__crLoginPrep && window.__crLoginPrep({email:''})".to_string(),
    );
}

fn mark_active_limited(st: &mut AppState) {
    mark_active_limited_at(st, None);
}

fn mark_active_limited_at(st: &mut AppState, reset_at: Option<u64>) {
    let email = st.active.email.clone();
    if email.is_empty() {
        return;
    }
    let now = store::now_iso();
    let epoch = store::now_epoch();
    let reset = reset_at
        .filter(|t| *t > epoch.saturating_sub(60))
        .unwrap_or(epoch.saturating_add(LIMIT_COOLDOWN_SECS));
    let mut changed = false;
    for a in st.accounts.iter_mut() {
        if a.email == email {
            a.status = "limited".to_string();
            a.last_limited = Some(now.clone());
            a.limited_at = Some(epoch);
            a.limit_reset_at = Some(reset);
            changed = true;
        }
    }
    if changed {
        persist_accounts(st);
        log(&format!("account limited: {email} (auto rotate after {LIMIT_COOLDOWN_SECS}s cooldown)"));
    boot_note(st, &format!("Limit terdeteksi: {} — ditandai TERBATAS", email));
    }
}

fn refresh_limited_accounts(st: &mut AppState) {
    let now = store::now_epoch();
    let mut changed = false;
    let mut ready_emails: Vec<String> = Vec::new();
    for a in st.accounts.iter_mut() {
        if a.status != "limited" {
            continue;
        }
        if a.limited_at.is_none() {
            a.limited_at = a.last_limited.as_deref().and_then(store::iso_to_epoch);
            changed = true;
        }
        if let Some(ts) = a.limited_at {
            let due = a.limit_reset_at.unwrap_or(ts.saturating_add(LIMIT_COOLDOWN_SECS));
            if now >= due {
                a.status = "ready".to_string();
                a.last_limited = None;
                a.limited_at = None;
                a.limit_reset_at = None;
                a.limit_reset_at = None;
                ready_emails.push(a.email.clone());
                changed = true;
            }
        }
    }
    if changed {
        persist_accounts(st);
    }
    for e in ready_emails {
        log(&format!("limit cooldown selesai -> akun siap dipakai lagi: {e}"));
    }
}

fn next_candidate(st: &mut AppState) -> Option<Account> {
    refresh_limited_accounts(st);
    let tried = &st.flags.tried_ids;
    let active_email = &st.active.email;
    let active_id = &st.active.account_id;
    st.accounts.iter().rev().find(|a| {
        a.id != *active_id
            && a.email != *active_email
            && !matches!(a.status.as_str(), "dead" | "limited" | "disabled")
            && a.cookies
                .get("sessionKey")
                .map(|v| !v.is_empty())
                .unwrap_or(false)
            && !tried.contains(&a.id)
    }).cloned()
}

fn begin_worker_switch(st: &mut AppState, target_id: &str, kind: &str, continued: bool) {
    let Some(target) = st.accounts.iter().find(|a| a.id == target_id).cloned() else {
        log("worker switch: target missing");
        st.flags.switching = false;
        st.flags.memory_capturing = false;
        st.flags.capture_job = CaptureJob::None;
        st.flags.capture_started = None;
        return;
    };
    st.flags.farming = false;
    st.flags.login = None;
    st.flags.login_target.clear();
    st.flags.login_started = None;
    st.flags.switch_started.get_or_insert_with(Instant::now);
    st.flags.worker_cookie_pending = false;
    st.flags.worker_started = Some(Instant::now());
    st.flags.worker_job = WorkerJob::Switch {
        target_id: target_id.to_string(),
        kind: kind.to_string(),
        email: target.email.clone(),
        continued,
    };
    st.flags.login_status = format!("Menyiapkan akun {} di latar belakang…", target.email);
    log(&format!(
        "worker switch prepare: {} (kind={kind}, continued={continued})",
        target.email
    ));
    let mut merged = target.cookies.clone();
    for (k, v) in st.last_good_cf.iter() {
        if !v.is_empty() {
            merged.insert(k.clone(), v.clone());
        }
    }
    eval(
        &st.farm_view,
        "try{localStorage.clear();sessionStorage.clear();}catch(e){}".to_string(),
    );
    apply_cookies_and_load(
        &st.farm_cm,
        &st.farm_view,
        merged,
        &target.org_uuid,
        "https://claude.ai/new",
    );
}

fn since_days_iso(days: u32) -> String {
    let arg = format!("-{} days", days);
    std::process::Command::new("date")
        .args(["-d", &arg, "+%Y-%m-%d %H:%M:%S"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

fn persist_accounts(st: &AppState) {
    let _ = st.store.save_accounts(&st.accounts);
    if let Some(tx) = &st.db_tx {
        let _ = tx.send(DbReq::SyncProfiles {
            accounts: st.accounts.clone(),
        });
    }
}

fn push_sessions_event(st: &AppState, name: &str, val: Value) {
    let js = format!("window.{name} && window.{name}({val});");
    eval(&st.view, js);
}

fn set_catalog(st: &mut AppState, catalog: Value) {
    if catalog.is_null() {
        return;
    }
    st.catalog_json = catalog.clone();
    push_sessions_event(st, "__crSetCatalog", catalog);
}

fn cache_detail(st: &mut AppState, conversation_id: &str, val: Value) {
    st.detail_cache
        .insert(conversation_id.to_string(), (val, Instant::now()));
    if !st.detail_order.contains(&conversation_id.to_string()) {
        st.detail_order.push_back(conversation_id.to_string());
    }
    while st.detail_order.len() > 32 {
        if let Some(old) = st.detail_order.pop_front() {
            st.detail_cache.remove(&old);
        }
    }
}

fn start_switch(st: &mut AppState, target_id: &str, kind: &str) -> Result<(), String> {
    if st.flags.switching {
        return Err("switch sedang berjalan".into());
    }
    if st.flags.farming {
        return Err("sedang farming akun".into());
    }
    if st.flags.login.is_some() {
        return Err("login sedang berjalan".into());
    }
    let target = st
        .accounts
        .iter()
        .find(|a| a.id == target_id)
        .cloned()
        .ok_or_else(|| "akun tidak ditemukan".to_string())?;
    if kind == "switch" && st.active.logged_in && st.active.email == target.email {
        return Ok(());
    }
    st.flags.switching = true;
    st.flags.switch_started.get_or_insert_with(Instant::now);
    st.flags.login_status = format!("Menyiapkan akun {} di latar belakang…", target.email);
    clear_login_fields(st);
    st.flags.login_status = format!("Menyiapkan akun {} di latar belakang…", target.email);
    let uri = st.view.uri().map(|s| s.to_string()).unwrap_or_default();
    let can_capture = st.settings.memory
        && st.active.logged_in
        && !st.active.email.is_empty()
        && uri.starts_with("https://claude.ai/");
    if can_capture {
        st.flags.memory_capturing = true;
        st.flags.capture_started = Some(Instant::now());
        st.flags.capture_job = CaptureJob::Switch {
            target_id: target_id.to_string(),
            kind: kind.to_string(),
        };
        st.flags.login_status = "Menyimpan memori percakapan aktif…".to_string();
        let js = format!(
            "window.__crCaptureMemory && window.__crCaptureMemory({});",
            json!({"org": st.active.org_uuid, "email": st.active.email})
        );
        eval(&st.view, js);
    } else {
        direct_switch(st, target_id, kind, false);
    }
    Ok(())
}

fn direct_switch(st: &mut AppState, target_id: &str, kind: &str, continued: bool) {
    let Some(tgt) = st.accounts.iter().find(|a| a.id == target_id).cloned() else {
        log("direct switch: target missing");
        st.flags.switching = false;
        st.flags.memory_capturing = false;
        st.flags.capture_job = CaptureJob::None;
        return;
    };
    boot_note(st, &format!("Memuat akun: {}", tgt.email));
    let has_session = tgt
        .cookies
        .get("sessionKey")
        .map(|v| !v.is_empty())
        .unwrap_or(false);
    if !has_session {
        log(&format!(
            "direct switch: {} belum punya sesi -> worker",
            tgt.email
        ));
        begin_worker_switch(st, target_id, kind, continued);
        return;
    }
    st.flags.switch_started.get_or_insert_with(Instant::now);
    let p = PendingSwitch {
        target_id: target_id.to_string(),
        kind: kind.to_string(),
        continued,
        cookies: tgt.cookies.clone(),
        email: tgt.email.clone(),
        account_uuid: tgt.account_uuid.clone(),
        org_uuid: tgt.org_uuid.clone(),
        from_worker: false,
    };
    request_switch_handoff(st, p);
}

fn request_switch_handoff(st: &mut AppState, p: PendingSwitch) {
    if p.kind == "session" || st.db_tx.is_none() {
        finish_pending_switch(st, &p);
        return;
    }
    let req_id = next_req_id();
    let from_account_id = if st.active.account_id.is_empty() {
        format!("email:{}", st.active.email)
    } else {
        st.active.account_id.clone()
    };
    let from_email = if st.active.email.is_empty() {
        st.memory.from_email.clone().unwrap_or_default()
    } else {
        st.active.email.clone()
    };
    let input = db::HandoffInput {
        req_id,
        from_account_id,
        from_email,
        to_account_id: p.target_id.clone(),
        to_email: p.email.clone(),
        transcript: st.memory.transcript.clone(),
        uuid: st.memory.uuid.clone().unwrap_or_default(),
        name: st.memory.name.clone().unwrap_or_default(),
        updated_at: st.memory.conversation_updated_at.clone().unwrap_or_default(),
        messages: Vec::new(),
        tail_n: db::HANDOFF_TAIL_MESSAGES,
    };
    st.flags.pending_switch = Some(p);
    st.flags.handoff_started = Some(Instant::now());
    if let Some(tx) = &st.db_tx {
        let _ = tx.send(DbReq::Handoff { req_id, input });
        log(&format!("handoff: queued req={req_id} (background db)"));
    }
    st.flags.login_status = "Menyimpan snapshot & handoff konteks…".to_string();
}

#[derive(Clone, Default)]
struct HotSnapshot {
    old_org: String,
    old_email: String,
    old_account_id: String,
    old_conv: String,
    old_logged_in: bool,
    old_uri: String,
}

fn chat_conv_from_uri(uri: &str) -> String {
    if let Some(pos) = uri.find("/chat/") {
        let rest = &uri[pos + 6..];
        let end = rest
            .find(|c: char| c == '/' || c == '?' || c == '#')
            .unwrap_or(rest.len());
        return rest[..end].to_string();
    }
    String::new()
}

fn hot_snapshot(st: &AppState) -> HotSnapshot {
    let uri = st.view.uri().map(|s| s.to_string()).unwrap_or_default();
    HotSnapshot {
        old_org: st.active.org_uuid.clone(),
        old_email: st.active.email.clone(),
        old_account_id: st.active.account_id.clone(),
        old_conv: chat_conv_from_uri(&uri),
        old_logged_in: st.active.logged_in,
        old_uri: uri,
    }
}

fn hot_switch_eligible(h: &HotSnapshot, target_has_session: bool, new_org: &str) -> bool {
    h.old_logged_in
        && !h.old_email.is_empty()
        && !h.old_org.is_empty()
        && !new_org.is_empty()
        && target_has_session
        && h.old_uri.starts_with("https://claude.ai/")
        && (h.old_uri.contains("/chat/") || h.old_uri.ends_with("/new"))
}

fn hot_switch_apply(
    st: &AppState,
    h: &HotSnapshot,
    target_id: &str,
    target_email: &str,
    new_org: &str,
    cookies: BTreeMap<String, String>,
    kind: &str,
) {
    if st.settings.memory {
        let mval = json!({
            "enabled": st.settings.memory,
            "transcript": st.memory.transcript.clone(),
            "chars": st.memory.chars,
            "updated_at": st.memory.saved_at,
            "saved_at": st.memory.saved_at,
            "from_email": st.memory.from_email,
        });
        eval(
            &st.view,
            format!("window.__crSetMemory && window.__crSetMemory({});", mval),
        );
    }
    let info = json!({
        "oldOrg": h.old_org.clone(),
        "newOrg": new_org,
        "oldEmail": h.old_email.clone(),
        "oldAccountId": h.old_account_id.clone(),
        "newEmail": target_email,
        "targetId": target_id,
        "oldConv": h.old_conv.clone(),
        "kind": kind,
    });
    eval(
        &st.view,
        format!("window.__crHotSwapBegin && window.__crHotSwapBegin({});", info),
    );
    let view_done = st.view.clone();
    let target_id_owned = target_id.to_string();
    let done: HotDone = Rc::new(RefCell::new(Some(Box::new(move || {
        eval(
            &view_done,
            format!(
                "window.__crHotSwapApplied && window.__crHotSwapApplied({{ok:true,targetId:{}}});",
                json!(target_id_owned)
            ),
        );
    }))));
    apply_cookies_hot(&st.cm, cookies, new_org, done);
    log(&format!(
        "hot switch -> {target_email} (kind={kind}, org {} -> {}, conv={})",
        h.old_org,
        new_org,
        if h.old_conv.is_empty() {
            "-"
        } else {
            &h.old_conv
        }
    ));
}

fn finish_pending_switch(st: &mut AppState, p: &PendingSwitch) {
    let t0 = Instant::now();
    let now = store::now_iso();
    let hot = hot_snapshot(st);
    for a in st.accounts.iter_mut() {
        if a.id == p.target_id {
            if !p.cookies.is_empty() {
                a.cookies = p.cookies.clone();
            }
            if !p.account_uuid.is_empty() {
                a.account_uuid = p.account_uuid.clone();
            }
            if !p.org_uuid.is_empty() {
                a.org_uuid = p.org_uuid.clone();
            }
            a.status = "active".to_string();
            a.last_used = Some(now.clone());
            a.last_limited = None;
            a.limited_at = None;
            a.limit_reset_at = None;
        } else if a.status == "active" {
            a.status = "ready".to_string();
        }
    }
    persist_accounts(st);
    st.flags.switching = false;
    st.flags.farming = false;
    st.flags.memory_capturing = false;
    st.flags.capture_job = CaptureJob::None;
    st.flags.capture_started = None;
    st.flags.worker_job = WorkerJob::None;
    st.flags.worker_cookie_pending = false;
    st.flags.worker_started = None;
    st.flags.login = None;
    st.flags.login_target.clear();
    st.flags.login_status.clear();
    st.flags.autologin = false;
    st.flags.autologin_last = Some("switched".to_string());
    st.flags.pending_switch = None;
    if p.kind == "switch" {
        st.flags.tried_ids.clear();
    }
    st.flags.ever_chat = true;
    st.flags.switch_last = Some(json!({
        "ok": true,
        "kind": p.kind,
        "account": p.email,
        "continued": p.continued,
    }));
    st.active = ActiveState {
        logged_in: true,
        email: p.email.clone(),
        account_uuid: p.account_uuid.clone(),
        org_uuid: p.org_uuid.clone(),
        account_id: p.target_id.clone(),
    };
    if p.from_worker {
        st.farm_view.load_uri("about:blank");
        st.farm_cm.delete_all_cookies();
    }
    let mut merged = p.cookies.clone();
    for (k, v) in st.last_good_cf.iter() {
        if !v.is_empty() {
            merged.insert(k.clone(), v.clone());
        }
    }
    let sw_ms = st
        .flags
        .switch_started
        .take()
        .map(|t| t.elapsed().as_millis())
        .unwrap_or(0);
    let ho_ms = st
        .flags
        .handoff_started
        .take()
        .map(|t| t.elapsed().as_millis())
        .unwrap_or(0);
    log(&format!(
        "switch -> {} (kind={}, continued={}, cookies={}) timing: switch_profile_ms={} handoff_ms={} apply_ms={}",
        p.email,
        p.kind,
        p.continued,
        merged.len(),
        sw_ms,
        ho_ms,
        t0.elapsed().as_millis()
    ));
    let target_has_session = p
        .cookies
        .get("sessionKey")
        .map(|v| !v.is_empty())
        .unwrap_or(false);
    if hot_switch_eligible(&hot, target_has_session, &p.org_uuid) {
        hot_switch_apply(st, &hot, &p.target_id, &p.email, &p.org_uuid, merged, &p.kind);
    } else {
        apply_cookies_fast(&st.cm, &st.view, merged, &p.org_uuid, "https://claude.ai/new");
    }
}

fn finish_capture(st: &mut AppState, mem: Option<Memory>) {
    let had = mem.is_some();
    if let Some(m) = mem {
        let saved = st.store.save_memory(m);
        st.store.save_last_chat(&saved.transcript, &saved);
        log(&format!(
            "memory saved: {} chars from {:?}",
            saved.chars, saved.from_email
        ));
        st.memory = saved;
        st.memory_dirty = true;
    }
    st.flags.memory_capturing = false;
    st.flags.capture_started = None;
    let job = std::mem::replace(&mut st.flags.capture_job, CaptureJob::None);
    match job {
        CaptureJob::Switch { target_id, kind } => direct_switch(st, &target_id, &kind, had),
        CaptureJob::Farm { activate } => start_farm_worker(st, activate),
        CaptureJob::Manual | CaptureJob::None => {}
    }
}

fn start_farm_worker(st: &mut AppState, activate: bool) {
    let keep_active = st.active.logged_in && !activate && !st.active.email.is_empty();
    let activate_now = !keep_active;
    st.flags.farm_activate = activate_now;
    st.flags.farming = true;
    st.flags.switching = false;
    st.flags.autologin = true;
    st.flags.autologin_last = Some("farming".to_string());
    st.flags.tried_ids.clear();
    st.flags.last_auto_try = None;
    st.flags.farm_attempts = 0;
    st.flags.worker_job = WorkerJob::Farm {
        activate: activate_now,
    };
    st.flags.worker_started = Some(Instant::now());
    if keep_active {
        log("worker: background farm while keeping active chat");
    } else {
        log("worker: background farm will activate new account and enter chat");
    }
    st.flags.login_status = if keep_active {
        "Membuat akun temp baru di latar belakang…".to_string()
    } else {
        "Membuat akun temp & masuk chat otomatis…".to_string()
    };
    boot_note(st, if keep_active { "Membuat akun temp baru (latar belakang)" } else { "Membuat akun temp & masuk chat" });
    start_temp_login(st);
}

fn start_farm_background(st: &mut AppState, activate: bool) -> Result<String, String> {
    if st.flags.farming || st.flags.switching {
        return Err("masih ada proses berjalan".into());
    }
    if st.flags.login.is_some() {
        return Err("login sedang berjalan".into());
    }
    st.flags.farming = true;
    st.flags.autologin = true;
    st.flags.autologin_last = Some("farming".to_string());
    st.flags.login_status = "Menyiapkan farm akun temp di latar belakang…".to_string();
    let uri = st.view.uri().map(|s| s.to_string()).unwrap_or_default();
    let can_capture = st.settings.memory
        && st.active.logged_in
        && !st.active.email.is_empty()
        && uri.starts_with("https://claude.ai/");
    if can_capture {
        st.flags.memory_capturing = true;
        st.flags.capture_started = Some(Instant::now());
        st.flags.capture_job = CaptureJob::Farm { activate };
        let js = format!(
            "window.__crCaptureMemory && window.__crCaptureMemory({});",
            json!({"org": st.active.org_uuid, "email": st.active.email})
        );
        eval(&st.view, js);
    } else {
        start_farm_worker(st, activate);
    }
    Ok("akun temp baru".to_string())
}

fn start_farm_flow(st: &mut AppState) -> Result<String, String> {
    start_farm_background(st, false)
}

fn start_capture_only(st: &mut AppState) -> Result<(), String> {
    if st.flags.memory_capturing {
        return Err("capture sedang berjalan".into());
    }
    if st.flags.switching || st.flags.farming {
        return Err("proses lain berjalan".into());
    }
    if !st.active.logged_in {
        return Err("belum login".into());
    }
    st.flags.memory_capturing = true;
    st.flags.capture_started = Some(Instant::now());
    st.flags.capture_job = CaptureJob::Manual;
    let js = format!(
        "window.__crCaptureMemory && window.__crCaptureMemory({});",
        json!({"org": st.active.org_uuid, "email": st.active.email})
    );
    eval(&st.view, js);
    Ok(())
}

fn start_rotate_action(st: &mut AppState) -> Result<String, String> {
    if st.flags.switching {
        return Err("switch sedang berjalan".into());
    }
    if st.flags.farming {
        return Err("farming sedang berjalan".into());
    }
    if st.flags.login.is_some() {
        return Err("login sedang berjalan".into());
    }
    if let Some(c) = next_candidate(st) {
        start_switch(st, &c.id, "rotate")?;
        return Ok(c.email);
    }
    st.flags.farm_batch = 0;
    start_farm_background(st, true)
}

fn worker_reset(st: &mut AppState, url: &str) {
    st.farm_cm.delete_all_cookies();
    eval(
        &st.farm_view,
        "try{localStorage.clear();sessionStorage.clear();}catch(e){}".to_string(),
    );
    st.farm_view.load_uri(url);
}

fn retry_main_login(st: &mut AppState, reason: &str) {
    if !st.flags.main_login {
        return;
    }
    st.flags.farm_attempts = st.flags.farm_attempts.saturating_add(1);
    if st.flags.farm_attempts > 12 {
        log("main login: terlalu banyak percobaan — berhenti");
        let seq = st.flags.login_seq;
        handle_mail_error(st, seq, format!("gagal setelah {} percobaan", st.flags.farm_attempts));
        return;
    }
    log(&format!(
        "main login retry #{}: {reason} -> rotate warp",
        st.flags.farm_attempts
    ));
    boot_note(st, &format!("{reason} — rotasi IP WARP"));
    st.flags.login_status = format!("{reason} — rotasi IP WARP & coba lagi…");
    st.flags.login_seq += 1;
    st.flags.cancel.store(true, Ordering::Relaxed);
    st.flags.login = None;
    st.flags.login_target.clear();
    st.flags.main_login = false;
    st.flags.warp_rotating = true;
    rotate_warp_async(st);
}

fn spawn_first_login(st: &mut AppState, seq: u64, email: String) {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    let tx = st.tx.clone();
    let script = st.store.root.join("first_login.py");
    if let Err(e) = std::fs::write(&script, include_str!("../scripts/first_login.py")) {
        log(&format!("first_login: tulis helper gagal: {e}"));
    }
    log(&format!("first_login: spawn helper email={email}"));
    thread::spawn(move || {
        let spawned = Command::new("python3")
            .arg(&script)
            .arg("--email")
            .arg(&email)
            .arg("--timeout")
            .arg("90")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => {
                let _ = tx.send(Ev::FirstLoginDone {
                    seq,
                    email,
                    ok: false,
                    cookies: BTreeMap::new(),
                    account_uuid: String::new(),
                    org_uuid: String::new(),
                    err: format!("gagal menjalankan python3: {e}"),
                    code: "spawn".to_string(),
                    ua: String::new(),
                });
                return;
            }
        };
        if let Some(er) = child.stderr.take() {
            thread::spawn(move || {
                let r = BufReader::new(er);
                for line in r.lines().map_while(Result::ok) {
                    let line = line.trim();
                    if !line.is_empty() {
                        log(&format!("first_login: {line}"));
                    }
                }
            });
        }
        let mut got = false;
        if let Some(so) = child.stdout.take() {
            let r = BufReader::new(so);
            for line in r.lines().map_while(Result::ok) {
                let line = line.trim().to_string();
                if let Some(rest) = line.strip_prefix("STAGE ") {
                    let _ = tx.send(Ev::FirstLoginStage {
                        seq,
                        text: rest.to_string(),
                    });
                } else if let Some(rest) = line.strip_prefix("RESULT ") {
                    match serde_json::from_str::<Value>(rest) {
                        Ok(v) => {
                            let mut cookies = BTreeMap::new();
                            if let Some(obj) = v.get("cookies").and_then(|c| c.as_object()) {
                                for (k, val) in obj {
                                    if let Some(sv) = val.as_str() {
                                        cookies.insert(k.clone(), sv.to_string());
                                    }
                                }
                            }
                            let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                            let em = v
                                .get("email")
                                .and_then(|x| x.as_str())
                                .unwrap_or("")
                                .to_string();
                            let _ = tx.send(Ev::FirstLoginDone {
                                seq,
                                email: if em.is_empty() { email.clone() } else { em },
                                ok,
                                cookies,
                                account_uuid: v
                                    .get("account_uuid")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                                org_uuid: v
                                    .get("org_uuid")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                                err: v
                                    .get("error")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                                code: v
                                    .get("code")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                                ua: v
                                    .get("ua")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                            });
                            got = true;
                        }
                        Err(e) => {
                            log(&format!("first_login: RESULT parse error: {e}"));
                        }
                    }
                }
            }
        }
        let _ = child.wait();
        if !got {
            let _ = tx.send(Ev::FirstLoginDone {
                seq,
                email,
                ok: false,
                cookies: BTreeMap::new(),
                account_uuid: String::new(),
                org_uuid: String::new(),
                err: "helper berhenti tanpa hasil".to_string(),
                code: "no_result".to_string(),
                ua: String::new(),
            });
        }
    });
}

fn spawn_cf_refresh(st: &mut AppState) {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    if st.flags.cf_refreshing {
        return;
    }
    let now = Instant::now();
    if let Some(t) = st.flags.cf_last_refresh {
        if now.duration_since(t) < Duration::from_secs(12) {
            log("cf refresh: cooldown — lewati");
            return;
        }
    }
    st.flags.cf_refreshing = true;
    st.flags.cf_last_refresh = Some(now);
    let tx = st.tx.clone();
    let script = st.store.root.join("first_login.py");
    if let Err(e) = std::fs::write(&script, include_str!("../scripts/first_login.py")) {
        log(&format!("cf refresh: tulis helper gagal: {e}"));
    }
    let ua = st.native_ua.clone();
    log(&format!(
        "cf refresh: spawn helper ua={:?}",
        if ua.is_empty() { "default" } else { &ua[..ua.len().min(60)] }
    ));
    thread::spawn(move || {
        let mut cmd = Command::new("python3");
        cmd.arg(&script)
            .arg("--mode")
            .arg("cf")
            .arg("--timeout")
            .arg("45");
        if !ua.is_empty() {
            cmd.arg("--ua").arg(&ua);
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = tx.send(Ev::CfRefreshDone {
                    ok: false,
                    cookies: BTreeMap::new(),
                    ua: String::new(),
                    err: format!("gagal menjalankan python3: {e}"),
                });
                return;
            }
        };
        if let Some(er) = child.stderr.take() {
            thread::spawn(move || {
                let r = BufReader::new(er);
                for line in r.lines().map_while(Result::ok) {
                    let line = line.trim();
                    if !line.is_empty() {
                        log(&format!("cf refresh: {line}"));
                    }
                }
            });
        }
        let mut done = false;
        if let Some(so) = child.stdout.take() {
            let r = BufReader::new(so);
            for line in r.lines().map_while(Result::ok) {
                let line = line.trim().to_string();
                if let Some(rest) = line.strip_prefix("STAGE ") {
                    log(&format!("cf refresh stage: {rest}"));
                } else if let Some(rest) = line.strip_prefix("RESULT ") {
                    match serde_json::from_str::<Value>(rest) {
                        Ok(v) => {
                            let mut cookies = BTreeMap::new();
                            if let Some(obj) = v.get("cookies").and_then(|c| c.as_object()) {
                                for (k, val) in obj {
                                    if let Some(sv) = val.as_str() {
                                        if cf_name(k) && !sv.is_empty() {
                                            cookies.insert(k.clone(), sv.to_string());
                                        }
                                    }
                                }
                            }
                            let _ = tx.send(Ev::CfRefreshDone {
                                ok: v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false),
                                cookies,
                                ua: v
                                    .get("ua")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                                err: v
                                    .get("error")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                            });
                            done = true;
                        }
                        Err(e) => log(&format!("cf refresh: RESULT parse error: {e}")),
                    }
                }
            }
        }
        let _ = child.wait();
        if !done {
            let _ = tx.send(Ev::CfRefreshDone {
                ok: false,
                cookies: BTreeMap::new(),
                ua: String::new(),
                err: "helper berhenti tanpa hasil".to_string(),
            });
        }
    });
}

fn start_main_login(st: &mut AppState) {
    if st.flags.login.is_some() {
        return;
    }
    st.flags.login_seq += 1;
    let seq = st.flags.login_seq;
    st.flags.main_login = true;
    st.flags.farming = false;
    st.flags.switching = false;
    st.flags.login = Some(LoginState {
        email: String::new(),
        local: String::new(),
        domain: String::new(),
    });
    st.flags.login_target.clear();
    st.flags.login_started = Some(Instant::now());
    st.flags.login_status = "Menyiapkan akun temp…".to_string();
    st.flags.autologin = true;
    st.flags.autologin_last = Some("preparing_email".to_string());
    log("main: start temp login (visible view)");
    let uri = st.view.uri().map(|s| s.to_string()).unwrap_or_default();
    let _ = uri;
    // Helper (Patchright) yang mengurus login; view utama dibiarkan netral
    // supaya auto-login JS tidak mengirim magic link kedua yang membatalkan link helper.
    st.view.load_uri("about:blank");
    let tx = st.tx.clone();
    thread::spawn(move || {
        log("main: new_email thread start");
        match net::new_email() {
            Ok((local, domain, email)) => {
                log(&format!("main: new_email got {email}"));
                let _ = tx.send(Ev::EmailReady {
                    seq,
                    local,
                    domain,
                    email,
                });
            }
            Err(err) => {
                log(&format!("main: new_email error {err}"));
                let _ = tx.send(Ev::EmailFailed { seq, err });
            }
        }
    });
}

fn start_temp_login(st: &mut AppState) {
    if st.flags.login.is_some() {
        return;
    }
    st.flags.login_seq += 1;
    let seq = st.flags.login_seq;
    st.flags.login = Some(LoginState {
        email: String::new(),
        local: String::new(),
        domain: String::new(),
    });
    st.flags.login_target.clear();
    st.flags.login_started = Some(Instant::now());
    st.flags.login_status = "Menyiapkan email temp di latar belakang…".to_string();
    st.flags.autologin = true;
    st.flags.autologin_last = Some("preparing_email".to_string());
    st.flags.worker_cookie_pending = false;
    st.flags.worker_started = Some(Instant::now());
    log("worker: start temp login (background)");
    // Seed the hidden worker with main-view Cloudflare clearance cookies so the
    // farm login skips the JS challenge and goes straight to the email form.
    let worker_cf: BTreeMap<String, String> = st
        .last_good_cf
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if !worker_cf.is_empty() {
        log(&format!("worker: seed cf cookies={}", worker_cf.len()));
        apply_cookies_and_load(
            &st.farm_cm,
            &st.farm_view,
            worker_cf,
            "",
            "https://claude.ai/login",
        );
    } else {
        worker_reset(st, "https://claude.ai/login");
    }
    let tx = st.tx.clone();
    thread::spawn(move || {
        log("worker: new_email thread start");
        match net::new_email() {
            Ok((local, domain, email)) => {
                log(&format!("worker: new_email got {email}"));
                let _ = tx.send(Ev::EmailReady {
                    seq,
                    local,
                    domain,
                    email,
                });
            }
            Err(err) => {
                log(&format!("worker: new_email error {err}"));
                let _ = tx.send(Ev::EmailFailed { seq, err });
            }
        }
    });
}

fn boot_note(st: &mut AppState, msg: &str) {
    if msg.is_empty() {
        return;
    }
    let line = format!("{} {}", store::now_iso().chars().skip(11).collect::<String>(), msg);
    if st.flags.boot_log.last().map(|l| l.ends_with(msg)).unwrap_or(false) {
        return;
    }
    st.flags.boot_log.push(line);
    let len = st.flags.boot_log.len();
    if len > 8 {
        st.flags.boot_log.drain(0..len - 8);
    }
    log(&format!("boot: {msg}"));
}

fn attempt_begin(st: &mut AppState, label: &str) {
    let pending = st.flags.farm_steps.last()
        .and_then(|v| v.get("state"))
        .and_then(|v| v.as_str())
        .map(|x| x == "pending")
        .unwrap_or(false);
    if pending {
        let n = st.flags.farm_steps.last()
            .and_then(|v| v.get("n"))
            .and_then(|v| v.as_u64())
            .unwrap_or(st.flags.farm_attempt_no as u64 + 1);
        st.flags.farm_attempt_no = n as u32;
        if let Some(last) = st.flags.farm_steps.last_mut() {
            *last = json!({"n": n, "state": "trying", "text": label});
        }
    } else {
        st.flags.farm_attempt_no += 1;
        let n = st.flags.farm_attempt_no;
        st.flags.farm_steps.push(json!({"n": n, "state": "trying", "text": label}));
    }
    let len = st.flags.farm_steps.len();
    if len > 10 {
        st.flags.farm_steps.drain(0..len - 10);
    }
    log(&format!("farm attempt #{}: {label}", st.flags.farm_attempt_no));
}

fn attempt_stage(st: &mut AppState, text: &str) {
    if let Some(last) = st.flags.farm_steps.last_mut() {
        if last.get("state").and_then(|v| v.as_str()) == Some("trying") {
            let n = last.get("n").cloned().unwrap_or(json!(st.flags.farm_attempt_no));
            *last = json!({"n": n, "state": "trying", "text": text});
        }
    }
}

fn attempt_done(st: &mut AppState, ok: bool, note: &str, next_pending: bool) {
    let mut n = st.flags.farm_attempt_no as u64;
    let mut hit = false;
    if let Some(last) = st.flags.farm_steps.last_mut() {
        if last.get("state").and_then(|v| v.as_str()) == Some("trying") {
            hit = true;
            n = last.get("n").and_then(|v| v.as_u64()).unwrap_or(n);
            *last = json!({"n": n, "state": if ok { "ok" } else { "fail" }, "text": note});
        }
    }
    if hit && !ok && next_pending {
        st.flags.farm_steps.push(json!({
            "n": n + 1,
            "state": "pending",
            "text": format!("Lanjut akun #{}…", n + 1)
        }));
        let len = st.flags.farm_steps.len();
        if len > 10 {
            st.flags.farm_steps.drain(0..len - 10);
        }
    }
}

fn rotate_warp_async(st: &AppState) {
    let tx = st.tx.clone();
    std::thread::spawn(move || {
        let run = |args: &[&str]| {
            let _ = std::process::Command::new("warp-cli")
                .arg("--accept-tos")
                .args(args)
                .output();
        };
        run(&["disconnect"]);
        std::thread::sleep(Duration::from_millis(1200));
        run(&["registration", "delete"]);
        std::thread::sleep(Duration::from_millis(3200));
        run(&["registration", "new"]);
        std::thread::sleep(Duration::from_millis(600));
        run(&["connect"]);
        let mut ok = false;
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(1000));
            let connected = std::process::Command::new("warp-cli")
                .args(["--accept-tos", "status"])
                .output()
                .map(|o| {
                    let low = String::from_utf8_lossy(&o.stdout).to_lowercase();
                    low.contains("connected") && !low.contains("disconnected") && !low.contains("not connected")
                })
                .unwrap_or(false);
            if !connected {
                continue;
            }
            // pastikan proxy WARP lokal benar-benar melayani request
            let proxy_ok = std::process::Command::new("curl")
                .args([
                    "-sS", "-m", "4", "-o", "/dev/null", "-w", "%{http_code}",
                    "-x", "http://127.0.0.1:40000", "https://claude.ai/api/auth/login_methods",
                ])
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            if proxy_ok {
                ok = true;
                break;
            }
        }
        let _ = tx.send(Ev::WarpRotateDone(ok));
    });
}

fn retry_farm_new_email(st: &mut AppState, reason: &str) {
    if !st.flags.farming {
        return;
    }
    st.flags.farm_attempts = st.flags.farm_attempts.saturating_add(1);
    if st.flags.farm_attempts > 40 {
        log("farm: terlalu banyak percobaan — berhenti");
        let seq = st.flags.login_seq;
        st.flags.farm_batch = 0;
        handle_mail_error(st, seq, format!("gagal setelah {} percobaan", st.flags.farm_attempts));
        return;
    }
    if let Some(c) = st.flags.login.take() {
        let _ = c;
    }
    st.flags.cancel.store(true, Ordering::Relaxed);
    st.flags.login_target.clear();
    st.flags.worker_cookie_pending = false;
    st.flags.login_status = format!("{reason} — rotasi IP WARP & coba akun temp baru…");
    boot_note(st, &format!("{reason} — rotasi IP WARP"));
    log(&format!("farm retry #{}: {reason} -> rotate warp", st.flags.farm_attempts));
    st.flags.warp_rotating = true;
    rotate_warp_async(st);
}

fn ensure_login(st: &mut AppState) {
    if st.flags.warp_rotating {
        return;
    }
    if st.flags.switching || st.flags.farming || st.flags.login.is_some() {
        return;
    }
    if let Some(t) = st.flags.last_login_trigger {
        if t.elapsed() < Duration::from_millis(300) {
            return;
        }
    }
    st.flags.last_login_trigger = Some(Instant::now());

    if st.flags.force_new {
        st.flags.force_new = false;
        st.flags.farm_batch = 0;
        st.flags.tried_ids.clear();
        st.flags.last_auto_try = None;
        let activate = !st.active.logged_in;
        start_farm_worker(st, activate);
        return;
    }

    // previous pool account failed to log in -> mark dead
    if let Some(last_id) = st.flags.last_auto_try.take() {
        if !st.active.logged_in {
            let mut changed = false;
            for a in st.accounts.iter_mut() {
                if a.id == last_id && a.status == "active" {
                    a.status = "dead".to_string();
                    changed = true;
                }
            }
            if changed {
                persist_accounts(st);
            }
        }
    }
    if st.active.logged_in {
        return;
    }
    st.flags.autologin = true;
    st.flags.autologin_last = Some("checking_pool".to_string());
    if let Some(cand) = next_candidate(st) {
        st.flags.tried_ids.push(cand.id.clone());
        st.flags.last_auto_try = Some(cand.id.clone());
        st.flags.login_status = format!("Mencoba akun pool: {}", cand.email);
        boot_note(st, &format!("Mencoba akun: {}", cand.email));
        log(&format!("autologin try pool account {}", cand.email));
        let id = cand.id.clone();
        if let Err(e) = start_switch(st, &id, "autologin") {
            log(&format!("autologin switch error: {e}"));
            st.flags.login_status = format!("Gagal switch: {e}");
        }
        return;
    }
    st.flags.login_status = "Pool tidak valid — membuat akun temp baru di latar belakang…".to_string();
    if st.accounts.is_empty() {
        boot_note(st, "Belum ada akun — login akun temp pertama");
        log("no accounts -> main-view temp login");
        st.flags.farm_batch = 0;
        st.flags.last_login_trigger = Some(Instant::now());
        start_main_login(st);
        return;
    } else {
        boot_note(st, "Semua akun pool gagal — membuat akun temp baru");
    }
    log("no valid pool account -> temp login (background worker)");
    st.flags.farm_batch = 0;
    start_farm_worker(st, true);
}

fn handle_logged_in(st: &mut AppState, email: String, account_uuid: String, org_uuid: String) {
    if email.is_empty() {
        return;
    }
    let busy_other = st.flags.switching
        || matches!(st.flags.worker_job, WorkerJob::Switch { .. })
        || (st.flags.farming && st.active.logged_in);
    if busy_other {
        log(&format!("main logged_in ignored while worker busy: {email}"));
        return;
    }
    log(&format!("logged_in: {email} org={org_uuid}"));
    boot_note(st, &format!("Login berhasil: {}", email));
    let existing_id = st
        .accounts
        .iter()
        .find(|a| a.email == email)
        .map(|a| a.id.clone())
        .unwrap_or_default();
    st.active = ActiveState {
        logged_in: true,
        email,
        account_uuid,
        org_uuid,
        account_id: existing_id,
    };
    st.flags.tried_ids.clear();
    st.flags.last_auto_try = None;
    st.flags.farming = false;
    st.flags.switching = false;
    st.flags.memory_capturing = false;
    st.flags.autologin = false;
    st.flags.autologin_last = Some("logged_in".to_string());
    st.flags.capture_job = CaptureJob::None;
    st.flags.capture_started = None;
    clear_login_fields(st);
    export_cookies(&st.cm, st.tx.clone(), false);
}

fn cf_name(k: &str) -> bool {
    k == "cf_clearance" || k == "__cf_bm" || k == "_cfuvid" || k.starts_with("cf_chl")
}

fn save_cf_cookies(st: &mut AppState, cookies: &BTreeMap<String, String>) {
    let mut changed = false;
    for (k, v) in cookies.iter() {
        if cf_name(k) && !v.is_empty() && st.last_good_cf.get(k) != Some(v) {
            st.last_good_cf.insert(k.clone(), v.clone());
            changed = true;
        }
    }
    if changed {
        let p = st.store_path_cf();
        if let Ok(s) = serde_json::to_string_pretty(&st.last_good_cf) {
            let _ = std::fs::write(p, s);
        }
    }
}

fn handle_worker_logged_in(
    st: &mut AppState,
    email: String,
    account_uuid: String,
    org_uuid: String,
) {
    if st.flags.worker_cookie_pending {
        return;
    }
    match st.flags.worker_job.clone() {
        WorkerJob::Farm { .. } => {
            if email.is_empty() || !st.flags.farming || st.flags.login.is_none() {
                return;
            }
            st.flags.worker_cookie_pending = true;
            st.flags.login_status = "Akun temp login — menyimpan sesi…".to_string();
            log(&format!("worker logged_in: {email} org={org_uuid}"));
            export_worker_cookies(
                st.farm_cm.clone(),
                st.tx.clone(),
                email,
                account_uuid,
                org_uuid,
            );
        }
        WorkerJob::Switch {
            target_id,
            email: expected,
            ..
        } => {
            let Some(acc) = st.accounts.iter().find(|a| a.id == target_id).cloned() else {
                return;
            };
            let email_ok = email.eq_ignore_ascii_case(&expected)
                || email.eq_ignore_ascii_case(&acc.email)
                || (!account_uuid.is_empty() && account_uuid == acc.account_uuid);
            if !email_ok {
                log(&format!(
                    "worker switch: email mismatch got={email} expected={expected}"
                ));
                handle_worker_switch_fail(st, "akun mengembalikan sesi berbeda");
                return;
            }
            st.flags.worker_cookie_pending = true;
            st.flags.login_status = format!("Akun {expected} siap — memindahkan sesi…");
            log(&format!("worker switch ready: {email} org={org_uuid}"));
            let org = if org_uuid.is_empty() {
                acc.org_uuid.clone()
            } else {
                org_uuid
            };
            export_worker_cookies(
                st.farm_cm.clone(),
                st.tx.clone(),
                expected,
                acc.account_uuid.clone(),
                org,
            );
        }
        WorkerJob::None => {}
    }
}

fn handle_worker_ready(
    st: &mut AppState,
    cookies: BTreeMap<String, String>,
    email: String,
    account_uuid: String,
    org_uuid: String,
) {
    match st.flags.worker_job.clone() {
        WorkerJob::Farm { activate } => {
            handle_farm_ready(st, cookies, email, account_uuid, org_uuid, activate)
        }
        WorkerJob::Switch { .. } => handle_switch_ready(st, cookies, account_uuid, org_uuid),
        WorkerJob::None => {}
    }
}

fn handle_farm_ready(
    st: &mut AppState,
    mut cookies: BTreeMap<String, String>,
    email: String,
    account_uuid: String,
    org_uuid: String,
    job_activate: bool,
) {
    if !st.flags.farming || email.is_empty() {
        return;
    }
    let hot = hot_snapshot(st);
    save_cf_cookies(st, &cookies);
    if !org_uuid.is_empty() && !cookies.contains_key("lastActiveOrg") {
        cookies.insert("lastActiveOrg".to_string(), org_uuid.clone());
    }
    let activate = job_activate || st.flags.farm_activate || !st.active.logged_in;
    let now = store::now_iso();
    let existing_idx = st.accounts.iter().position(|a| {
        a.email == email || (!account_uuid.is_empty() && a.account_uuid == account_uuid)
    });
    let mut is_new = false;
    let new_id;
    if activate {
        if let Some(i) = existing_idx {
            let a = &mut st.accounts[i];
            a.email = email.clone();
            a.account_uuid = account_uuid.clone();
            a.org_uuid = org_uuid.clone();
            a.cookies = cookies.clone();
            a.status = "active".to_string();
            a.last_used = Some(now.clone());
            a.last_limited = None;
            a.limited_at = None;
            a.limit_reset_at = None;
            new_id = a.id.clone();
        } else {
            is_new = true;
            let id = store::rand_str(10);
            new_id = id.clone();
            st.accounts.push(Account {
                id,
                added_at: now.clone(),
                email: email.clone(),
                cookies: cookies.clone(),
                account_uuid: account_uuid.clone(),
                org_uuid: org_uuid.clone(),
                status: "active".to_string(),
                notes: String::new(),
                last_used: Some(now.clone()),
                last_limited: None,
                limited_at: None,
                usage_5h: 0,
                usage_window: 0,
                limit_reset_at: None,
            });
        }
        for a in st.accounts.iter_mut() {
            if a.id != new_id && a.status == "active" {
                a.status = "ready".to_string();
            }
        }
        st.active = ActiveState {
            logged_in: true,
            email: email.clone(),
            account_uuid: account_uuid.clone(),
            org_uuid: org_uuid.clone(),
            account_id: new_id.clone(),
        };
    } else if let Some(i) = existing_idx {
        let a = &mut st.accounts[i];
        a.email = email.clone();
        a.cookies = cookies.clone();
        if a.account_uuid.is_empty() {
            a.account_uuid = account_uuid.clone();
        }
        if a.org_uuid.is_empty() {
            a.org_uuid = org_uuid.clone();
        }
        if a.status == "dead" || a.status == "limited" {
            a.status = "ready".to_string();
            a.last_limited = None;
            a.limited_at = None;
            a.limit_reset_at = None;
        }
    } else {
        is_new = true;
        let id = store::rand_str(10);
        st.accounts.push(Account {
            id,
            added_at: now.clone(),
            email: email.clone(),
            cookies: cookies.clone(),
            account_uuid: account_uuid.clone(),
            org_uuid: org_uuid.clone(),
            status: "ready".to_string(),
            notes: String::new(),
            last_used: None,
            last_limited: None,
            limited_at: None,
            usage_5h: 0,
            usage_window: 0,
            limit_reset_at: None,
        });
    }
    persist_accounts(st);
    if !activate {
        log(&format!(
            "farm queue: {email} masuk antrean rotate (status ready)"
        ));
    }

    st.flags.farming = false;
    st.flags.autologin = false;
    st.flags.autologin_last = Some("logged_in".to_string());
    st.flags.worker_cookie_pending = false;
    st.flags.worker_job = WorkerJob::None;
    st.flags.worker_started = None;
    st.flags.memory_capturing = false;
    st.flags.capture_job = CaptureJob::None;
    st.flags.capture_started = None;
    st.flags.switch_last = Some(json!({
        "ok": true,
        "kind": "farm",
        "account": email,
        "continued": false,
    }));
    clear_login_fields(st);
    log(&format!(
        "farm done -> {} (activate={}, new={})",
        email, activate, is_new
    ));
    boot_note(st, &format!("Akun baru siap: {}", email));
    if is_new {
        log(&format!("ADDED account={email}"));
    }
    st.farm_view.load_uri("about:blank");
    st.farm_cm.delete_all_cookies();
    if activate {
        let mut merged = cookies;
        for (k, v) in st.last_good_cf.iter() {
            if !v.is_empty() {
                merged.insert(k.clone(), v.clone());
            }
        }
        let target_has_session = merged
            .get("sessionKey")
            .map(|v| !v.is_empty())
            .unwrap_or(false);
        let target_id = st.active.account_id.clone();
        let target_email = st.active.email.clone();
        if hot_switch_eligible(&hot, target_has_session, &org_uuid) {
            hot_switch_apply(st, &hot, &target_id, &target_email, &org_uuid, merged, "farm");
        } else {
            apply_cookies_fast(&st.cm, &st.view, merged, &org_uuid, "https://claude.ai/new");
        }
    }
    if st.flags.farm_batch > 0 {
        st.flags.farm_batch -= 1;
        log(&format!(
            "farm queue: lanjut akun berikutnya (sisa {})",
            st.flags.farm_batch
        ));
        start_farm_worker(st, !st.active.logged_in);
    }
}

fn handle_switch_ready(
    st: &mut AppState,
    mut cookies: BTreeMap<String, String>,
    account_uuid: String,
    org_uuid: String,
) {
    let job = std::mem::replace(&mut st.flags.worker_job, WorkerJob::None);
    let WorkerJob::Switch {
        target_id,
        kind,
        email,
        continued,
    } = job
    else {
        return;
    };
    let Some(tgt) = st.accounts.iter().find(|a| a.id == target_id).cloned() else {
        handle_worker_switch_fail_terminal(st, "akun target hilang");
        return;
    };
    save_cf_cookies(st, &cookies);
    if !org_uuid.is_empty() && !cookies.contains_key("lastActiveOrg") {
        cookies.insert("lastActiveOrg".to_string(), org_uuid.clone());
    }
    let resolved_email = if tgt.email.is_empty() {
        email.clone()
    } else {
        tgt.email.clone()
    };
    let resolved_org = if org_uuid.is_empty() {
        tgt.org_uuid.clone()
    } else {
        org_uuid.clone()
    };
    let resolved_uuid = if account_uuid.is_empty() {
        tgt.account_uuid.clone()
    } else {
        account_uuid.clone()
    };
    st.flags.worker_cookie_pending = false;
    st.flags.worker_started = None;
    log(&format!(
        "worker switch prepare done -> {resolved_email} (kind={kind})"
    ));
    let p = PendingSwitch {
        target_id,
        kind,
        continued,
        cookies,
        email: resolved_email,
        account_uuid: resolved_uuid,
        org_uuid: resolved_org,
        from_worker: true,
    };
    request_switch_handoff(st, p);
}

fn handle_worker_switch_fail(st: &mut AppState, reason: &str) {
    let job = std::mem::replace(&mut st.flags.worker_job, WorkerJob::None);
    let WorkerJob::Switch {
        target_id,
        kind,
        email,
        ..
    } = job
    else {
        return;
    };
    st.flags.worker_started = None;
    st.flags.worker_cookie_pending = false;
    st.farm_view.load_uri("about:blank");
    st.farm_cm.delete_all_cookies();
    log(&format!("worker switch failed: {email} ({reason})"));
    boot_note(st, &format!("Gagal memuat {} — coba akun berikutnya", email));
    if let Some(a) = st.accounts.iter_mut().find(|a| a.id == target_id) {
        a.status = "dead".to_string();
    }
    persist_accounts(st);
    if !st.flags.tried_ids.contains(&target_id) {
        st.flags.tried_ids.push(target_id.clone());
    }
    st.flags.switching = false;
    st.flags.memory_capturing = false;
    st.flags.capture_job = CaptureJob::None;
    st.flags.capture_started = None;
    st.flags.autologin_last = Some(format!("switch_failed: {reason}"));
    st.flags.switch_last = Some(json!({
        "ok": false,
        "kind": kind,
        "account": email,
        "error": reason,
    }));
    push_result(
        st,
        json!({"ok": false, "type": kind, "error": format!("Akun gagal dimuat: {reason}")}),
    );
    if kind == "rotate" || kind == "autologin" {
        if let Some(c) = next_candidate(st) {
            log(&format!("worker switch: retry next candidate {}", c.email));
            st.flags.login_status = format!("Mencoba akun {}…", c.email);
            if let Err(e) = start_switch(st, &c.id, "rotate") {
                log(&format!("worker switch retry error: {e}"));
                handle_worker_switch_fail_terminal(st, reason);
            }
            return;
        }
        log("worker switch: no candidate -> farm temp account in background");
        if let Err(e) = start_farm_background(st, true) {
            log(&format!("worker switch fallback farm error: {e}"));
            handle_worker_switch_fail_terminal(st, reason);
        }
        return;
    }
    handle_worker_switch_fail_terminal(st, reason);
}

fn handle_worker_switch_fail_terminal(st: &mut AppState, reason: &str) {
    st.flags.switching = false;
    st.flags.login_status = format!("Gagal memuat akun: {reason}");
    log(&format!("worker switch terminal: {reason}"));
}

fn save_background_account(
    st: &mut AppState,
    email: &str,
    account_uuid: &str,
    org_uuid: &str,
    cookies: BTreeMap<String, String>,
) -> bool {
    if email.is_empty() {
        return false;
    }
    let now = store::now_iso();
    let mut merged = cookies;
    if !org_uuid.is_empty() && !merged.contains_key("lastActiveOrg") {
        merged.insert("lastActiveOrg".to_string(), org_uuid.to_string());
    }
    let mut is_new = false;
    if let Some(a) = st.accounts.iter_mut().find(|a| {
        a.email == email || (!account_uuid.is_empty() && a.account_uuid == account_uuid)
    }) {
        a.email = email.to_string();
        if !account_uuid.is_empty() {
            a.account_uuid = account_uuid.to_string();
        }
        if !org_uuid.is_empty() {
            a.org_uuid = org_uuid.to_string();
        }
        a.cookies = merged;
        if a.status == "dead" || a.status == "limited" {
            a.status = "ready".to_string();
            a.last_limited = None;
            a.limited_at = None;
            a.limit_reset_at = None;
        } else if a.status != "active" {
            a.status = "ready".to_string();
        }
    } else {
        is_new = true;
        let id = store::rand_str(10);
        st.accounts.push(Account {
            id,
            added_at: now,
            email: email.to_string(),
            cookies: merged,
            account_uuid: account_uuid.to_string(),
            org_uuid: org_uuid.to_string(),
            status: "ready".to_string(),
            notes: String::new(),
            last_used: None,
            last_limited: None,
            limited_at: None,
            usage_5h: 0,
            usage_window: 0,
            limit_reset_at: None,
        });
    }
    persist_accounts(st);
    is_new
}

fn save_logged_in_account(st: &mut AppState, mut cookies: BTreeMap<String, String>) {
    save_cf_cookies(st, &cookies);
    let email = st.active.email.clone();
    let uuid = st.active.account_uuid.clone();
    let org = st.active.org_uuid.clone();
    if email.is_empty() {
        log("save account skipped: empty email");
        return;
    }
    log(&format!(
        "exported cookies={} sessionKey={}",
        cookies.len(),
        cookies.contains_key("sessionKey")
    ));
    if !org.is_empty() && !cookies.contains_key("lastActiveOrg") {
        cookies.insert("lastActiveOrg".to_string(), org.clone());
    }
    let now = store::now_iso();
    let existing_idx = st
        .accounts
        .iter()
        .position(|a| a.email == email || (!uuid.is_empty() && a.account_uuid == uuid));
    let mut is_new = false;
    let new_id;
    if let Some(i) = existing_idx {
        let a = &mut st.accounts[i];
        a.email = email.clone();
        a.account_uuid = uuid.clone();
        a.org_uuid = org.clone();
        a.cookies = cookies;
        a.status = "active".to_string();
        a.last_used = Some(now);
        a.last_limited = None;
        a.limited_at = None;
        new_id = a.id.clone();
    } else {
        is_new = true;
        let id = store::rand_str(10);
        new_id = id.clone();
        st.accounts.push(Account {
            id,
            added_at: now.clone(),
            email: email.clone(),
            cookies,
            account_uuid: uuid.clone(),
            org_uuid: org.clone(),
            status: "active".to_string(),
            notes: String::new(),
            last_used: Some(now),
            last_limited: None,
            limited_at: None,
            usage_5h: 0,
            usage_window: 0,
            limit_reset_at: None,
        });
    }
    for a in st.accounts.iter_mut() {
        if a.id != new_id && a.status == "active" {
            a.status = "ready".to_string();
        }
    }
    st.active.account_id = new_id;
    persist_accounts(st);
    if is_new {
        log(&format!("ADDED account={email} id={}", st.active.account_id));
        st.flags.switch_last = Some(json!({
            "ok": true,
            "kind": "farm",
            "account": email,
            "continued": false,
        }));
    }
}

fn handle_mail_error(st: &mut AppState, seq: u64, err: String) {
    if seq != st.flags.login_seq || st.flags.login.is_none() {
        return;
    }
    let was_farm = st.flags.farming;
    log(&format!("login error: {err}"));
    let an = st.flags.farm_attempt_no;
    attempt_done(st, false, &format!("gagal ({err})"), false);
    if an > 0 {
        // biarkan langkah gagal terlihat; retry berikutnya menambah langkah baru
    }
    boot_note(st, &format!("Login gagal: {}", err));
    st.flags.login_seq += 1;
    st.flags.cancel.store(true, Ordering::Relaxed);
    st.flags.cancel = Arc::new(AtomicBool::new(false));
    st.flags.login = None;
    st.flags.login_target.clear();
    st.flags.login_started = None;
    st.flags.login_status = format!("Login gagal: {err}");
    st.flags.farming = false;
    st.flags.autologin = false;
    st.flags.autologin_last = Some(format!("failed: {err}"));
    st.flags.force_new = false;
    st.flags.worker_cookie_pending = false;
    st.flags.worker_job = WorkerJob::None;
    st.flags.worker_started = None;
    st.flags.last_login_trigger = Some(Instant::now());
    st.farm_view.load_uri("about:blank");
    st.farm_cm.delete_all_cookies();
    eval(
        &st.view,
        "window.__crLoginPrep && window.__crLoginPrep({email:''})".to_string(),
    );
    if !was_farm && st.accounts.is_empty() && !st.active.logged_in {
        st.flags.farm_attempts = st.flags.farm_attempts.saturating_add(1);
        if st.flags.farm_attempts <= 12 {
            st.flags.login_status = format!("{err} — rotasi IP WARP & coba lagi…");
            log(&format!(
                "main login retry #{} after error -> rotate warp",
                st.flags.farm_attempts
            ));
            st.flags.warp_rotating = true;
            rotate_warp_async(st);
        }
    }
    if was_farm && st.flags.farm_batch > 0 {
        st.flags.farm_batch -= 1;
        log(&format!(
            "farm queue: error -> lanjut akun berikutnya (sisa {})",
            st.flags.farm_batch
        ));
        start_farm_worker(st, !st.active.logged_in);
    }
}

fn handle_limit(st: &mut AppState, reason: &str, reset_at: Option<u64>) {
    let now = Instant::now();
    if let Some(t) = st.flags.last_limit {
        if t.elapsed() < Duration::from_secs(20) {
            return;
        }
    }
    st.flags.last_limit = Some(now);
    log(&format!("limit detected: {reason} reset_at={:?}", reset_at));
    mark_active_limited_at(st, reset_at);
    if st.settings.auto_rotate
        && !st.flags.switching
        && !st.flags.farming
        && st.flags.login.is_none()
    {
        boot_note(st, "Akun kena limit — pindah akun otomatis (tanpa reload)…");
        st.flags.login_status = "Limit — pindah ke akun berikutnya…".to_string();
        match start_rotate_action(st) {
            Ok(acc) => {
                log(&format!("auto rotate on limit -> {acc}"));
            }
            Err(e) => {
                log(&format!("auto rotate on limit gagal: {e}"));
                st.flags.login_status =
                    "Limit — gagal pindah otomatis, pilih akun manual.".to_string();
            }
        }
    } else {
        st.flags.login_status =
            "Limit — akun ditandai TERBATAS. Pilih akun lain atau tambah akun.".to_string();
        boot_note(st, "Akun kena limit — ditandai TERBATAS, ganti manual");
    }
}

fn handle_memory_capture(st: &mut AppState, v: &Value) {
    if !st.flags.memory_capturing {
        return;
    }
    let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
    let mut db_payload: Option<(
        String,
        String,
        String,
        String,
        String,
        String,
        Vec<(String, String)>,
        String,
    )> = None;
    let mem = if ok {
        let transcript = v
            .get("transcript")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        if transcript.trim().is_empty() {
            None
        } else {
            let s = |k: &str| -> Option<String> {
                v.get(k)
                    .and_then(|x| x.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
            };
            let from_email = s("from_email");
            let uuid = s("uuid");
            let name = s("name");
            let updated = s("updated_at");
            let org = s("org_uuid");
            let mut messages: Vec<(String, String)> = Vec::new();
            if let Some(arr) = v.get("messages").and_then(|x| x.as_array()) {
                for m in arr {
                    let role = m
                        .get("role")
                        .or_else(|| m.get("sender"))
                        .and_then(|x| x.as_str())
                        .unwrap_or("User")
                        .to_string();
                    let content = m
                        .get("content")
                        .or_else(|| m.get("text"))
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string();
                    if !content.trim().is_empty() {
                        messages.push((role, content));
                    }
                }
            }
            let storage_json = v
                .get("storage")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let email = from_email
                .clone()
                .unwrap_or_else(|| st.active.email.clone());
            let account_id = if !st.active.account_id.is_empty()
                && (st.active.email == email || from_email.is_none())
            {
                st.active.account_id.clone()
            } else {
                st.accounts
                    .iter()
                    .find(|a| a.email == email)
                    .map(|a| a.id.clone())
                    .unwrap_or_else(|| format!("email:{email}"))
            };
            db_payload = Some((
                account_id,
                email,
                uuid.clone().unwrap_or_default(),
                name.clone().unwrap_or_default(),
                updated.clone().unwrap_or_default(),
                transcript.clone(),
                messages,
                storage_json,
            ));
            Some(Memory {
                transcript,
                chars: 0,
                saved_at: None,
                from_email,
                org_uuid: org,
                uuid,
                name,
                conversation_updated_at: updated,
            })
        }
    } else {
        log(&format!(
            "capture failed: {}",
            v.get("error").and_then(|x| x.as_str()).unwrap_or("")
        ));
        None
    };
    if let Some((account_id, email, uuid, name, updated_at, transcript, messages, storage_json)) =
        db_payload
    {
        if let Some(tx) = &st.db_tx {
            let _ = tx.send(DbReq::Capture {
                account_id,
                email,
                uuid,
                name,
                updated_at,
                transcript,
                messages,
                storage_json,
            });
        }
    }
    finish_capture(st, mem);
}

fn handle_event(st: &mut AppState, ev: Ev) {
    match ev {
        Ev::DbSessions { req_id, rows, total, took_ms, error } => {
            let n = rows.as_array().map(|a| a.len()).unwrap_or(0);
            log(&format!(
                "timing: db_query_ms={took_ms} sessions_list rows={n} total={total} err={error}"
            ));
            push_sessions_event(
                st,
                "__crSessionsList",
                json!({
                    "req_id": req_id,
                    "rows": rows,
                    "total": total,
                    "took_ms": took_ms,
                    "error": error,
                }),
            );
        }
        Ev::DbDetail { req_id, conversation_id, messages, took_ms, error } => {
            log(&format!(
                "timing: db_query_ms={took_ms} session_detail id={conversation_id} err={error}"
            ));
            if error.is_empty() {
                let val = json!({
                    "conversation_id": conversation_id,
                    "messages": messages,
                    "took_ms": took_ms,
                });
                cache_detail(st, &conversation_id, val);
            }
            push_sessions_event(
                st,
                "__crSessionsDetail",
                json!({
                    "req_id": req_id,
                    "conversation_id": conversation_id,
                    "messages": messages,
                    "took_ms": took_ms,
                    "error": error,
                }),
            );
        }
        Ev::DbHandoff { req_id: _, payload, took_ms, error } => {
            if !error.is_empty() {
                log(&format!("handoff db error: {error} (db_query_ms={took_ms})"));
            } else if let Some(m) = db::memory_from_handoff(&payload) {
                let msgs = payload.get("messages").and_then(|x| x.as_u64()).unwrap_or(0);
                let tokens = payload.get("token_estimate").and_then(|x| x.as_u64()).unwrap_or(0);
                let saved = st.store.save_memory(m);
                st.store.save_last_chat(&saved.transcript, &saved);
                log(&format!(
                    "handoff rehydrated: messages={msgs} chars={} token≈{tokens} db_query_ms={took_ms}",
                    saved.chars
                ));
                st.memory = saved;
                st.memory_dirty = true;
            }
            if let Some(p) = st.flags.pending_switch.clone() {
                finish_pending_switch(st, &p);
            }
        }
        Ev::DbBulk { req_id, payload, took_ms, error } => {
            log(&format!(
                "timing: db_query_ms={took_ms} bulk_context err={error}"
            ));
            if !error.is_empty() || payload.is_null() {
                push_sessions_event(
                    st,
                    "__crSessionsBulkDone",
                    json!({
                        "ok": false,
                        "req_id": req_id,
                        "error": if error.is_empty() { "gagal memuat konteks".to_string() } else { error },
                    }),
                );
                return;
            }
            let transcript = payload.get("transcript").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let convs = payload.get("conversations").and_then(|x| x.as_u64()).unwrap_or(0);
            let msgs = payload.get("messages").and_then(|x| x.as_u64()).unwrap_or(0);
            let tokens = payload.get("token_estimate").and_then(|x| x.as_u64()).unwrap_or(0);
            if transcript.trim().is_empty() {
                push_sessions_event(
                    st,
                    "__crSessionsBulkDone",
                    json!({"ok": false, "req_id": req_id, "error": "tidak ada pesan untuk dimuat"}),
                );
                return;
            }
            let existing = st.memory.transcript.trim().to_string();
            let combined = if existing.is_empty() {
                transcript
            } else {
                format!("{existing}\n\n[Konteks dimuat dari sesi lain]\n{transcript}")
            };
            let mem = Memory {
                transcript: combined,
                chars: 0,
                saved_at: None,
                from_email: st.memory.from_email.clone(),
                org_uuid: st.memory.org_uuid.clone(),
                uuid: st.memory.uuid.clone(),
                name: st.memory.name.clone(),
                conversation_updated_at: st.memory.conversation_updated_at.clone(),
            };
            let saved = st.store.save_memory(mem);
            st.store.save_last_chat(&saved.transcript, &saved);
            st.memory = saved;
            st.memory_dirty = true;
            eval(&st.view, "window.__crArmContext && window.__crArmContext();".to_string());
            log(&format!(
                "bulk context loaded: convs={convs} msgs={msgs} tokens≈{tokens} chars={}",
                st.memory.chars
            ));
            push_sessions_event(
                st,
                "__crSessionsBulkDone",
                json!({
                    "ok": true,
                    "req_id": req_id,
                    "conversations": convs,
                    "messages": msgs,
                    "token_estimate": tokens,
                    "chars": st.memory.chars,
                    "took_ms": took_ms,
                }),
            );
        }
        Ev::DbCapture { conversation_id, inserted, took_ms, catalog } => {
            log(&format!(
                "timing: db_query_ms={took_ms} capture inserted={inserted} conv={conversation_id}"
            ));
            set_catalog(st, catalog);
        }
        Ev::DbSyncBatch { req_id, conversations, inserted, catalog, took_ms, error } => {
            log(&format!(
                "timing: db_query_ms={took_ms} session_sync_done convs={conversations} new_msgs={inserted} err={error}"
            ));
            set_catalog(st, catalog);
            push_sessions_event(
                st,
                "__crSessionsSyncDone",
                json!({
                    "req_id": req_id,
                    "conversations": conversations,
                    "inserted": inserted,
                    "took_ms": took_ms,
                    "error": error,
                }),
            );
        }
        Ev::DbCatalog { req_id: _, catalog, took_ms, error } => {
            if !error.is_empty() {
                log(&format!("db catalog error: {error} (took {took_ms}ms)"));
            } else {
                set_catalog(st, catalog);
            }
        }
        Ev::DbResolve { req_id: _, client_id, payload, took_ms, error } => {
            if !error.is_empty() {
                log(&format!("session resolve gagal: {error} (db_query_ms={took_ms})"));
                push_sessions_event(
                    st,
                    "__crSessionContext",
                    json!({
                        "client_id": client_id,
                        "ok": false,
                        "error": error,
                        "took_ms": took_ms,
                    }),
                );
            } else {
                log(&format!(
                    "session resolve ok: {} q={} ({took_ms}ms)",
                    payload.get("name").and_then(|x| x.as_str()).unwrap_or(""),
                    payload.get("chars").and_then(|x| x.as_u64()).unwrap_or(0)
                ));
                let mut out = payload;
                if let Some(o) = out.as_object_mut() {
                    o.insert("client_id".into(), json!(client_id));
                    o.insert("took_ms".into(), json!(took_ms));
                }
                push_sessions_event(st, "__crSessionContext", out);
            }
        }
        Ev::Cookies(cookies) => save_logged_in_account(st, cookies),
        Ev::WorkerCookies {
            cookies,
            email,
            account_uuid,
            org_uuid,
        } => handle_worker_ready(st, cookies, email, account_uuid, org_uuid),
        Ev::StartupCookies(cookies) => {
            st.startup_done = true;
            st.flags.startup_at = Some(Instant::now());
            let has_session = cookies
                .get("sessionKey")
                .map(|v| !v.is_empty())
                .unwrap_or(false);
            log(&format!(
                "startup cookies={} sessionKey={}",
                cookies.len(),
                has_session
            ));
            let sk = cookies.get("sessionKey").cloned().unwrap_or_default();
            let by_cookie = st
                .accounts
                .iter()
                .find(|a| a.cookies.get("sessionKey").map(|v| v == &sk).unwrap_or(false))
                .cloned();
            // Akun utama = akun pertama di daftar yang punya sesi dan tidak mati.
            // Ini yang dipakai langsung saat app dibuka lagi (gak perlu farm ulang).
            let primary = st
                .accounts
                .iter()
                .find(|a| {
                    a.cookies
                        .get("sessionKey")
                        .map(|v| !v.is_empty())
                        .unwrap_or(false)
                        && !matches!(a.status.as_str(), "dead" | "disabled")
                })
                .cloned();
            let chosen = primary.or(by_cookie);
            st.flags.last_auto_try = None;
            st.flags.tried_ids.clear();
            if let Some(acc) = chosen {
                let has_alt = st.accounts.iter().any(|a| {
                    a.id != acc.id
                        && !matches!(a.status.as_str(), "dead" | "limited" | "disabled")
                        && a.cookies
                            .get("sessionKey")
                            .map(|v| !v.is_empty())
                            .unwrap_or(false)
                });
                let skip = matches!(acc.status.as_str(), "dead" | "disabled" | "limited") && has_alt;
                if skip {
                    log(&format!(
                        "startup: skip sesi {} (status={}) -> langsung akun pool lain",
                        acc.email, acc.status
                    ));
                    boot_note(st, &format!("Sesi {} tidak valid ({}) — pindah akun", acc.email, acc.status));
                    st.flags.tried_ids.push(acc.id.clone());
                    ensure_login(st);
                } else {
                    log(&format!("startup: loading saved session directly for {}", acc.email));
                    boot_note(st, &format!("Memuat akun utama: {}", acc.email));
                    st.flags.login_status = "Memuat sesi tersimpan…".to_string();
                    st.flags.tried_ids.push(acc.id.clone());
                    st.flags.last_auto_try = Some(acc.id.clone());
                    let mut merged = acc.cookies.clone();
                    for (k, v) in st.last_good_cf.iter() {
                        if !v.is_empty() {
                            merged.insert(k.clone(), v.clone());
                        }
                    }
                    apply_cookies_fast(
                        &st.cm,
                        &st.view,
                        merged,
                        &acc.org_uuid,
                        "https://claude.ai/new",
                    );
                }
            } else {
                log("startup: no saved account session -> pool/farm login");
                boot_note(st, "Belum ada sesi tersimpan — siapkan akun temp");
                ensure_login(st);
            }
        }
        Ev::WarpRotateDone(ok) => {
            st.flags.warp_rotating = false;
            if ok {
                log("warp: rotated to new IP");
                boot_note(st, "IP WARP baru siap — lanjut farm");
                st.flags.warp_status = "connected".to_string();
                if st.flags.farming && st.flags.login.is_none() {
                    start_temp_login(st);
                } else if st.accounts.is_empty()
                    && !st.active.logged_in
                    && st.flags.login.is_none()
                {
                    start_main_login(st);
                }
            } else {
                log("warp: rotate failed");
                boot_note(st, "Rotasi WARP gagal — coba akun temp lagi");
                if st.flags.farming && st.flags.login.is_none() {
                    start_temp_login(st);
                } else if st.accounts.is_empty()
                    && !st.active.logged_in
                    && st.flags.login.is_none()
                {
                    start_main_login(st);
                }
            }
        }
        Ev::NetFail {
            seq,
            email,
            status,
            body,
        } => {
            if seq != st.flags.login_seq || st.flags.login.is_none() {
                return;
            }
            let disabled = body.contains("signups_disabled") || body.contains("permission_error");
            log(&format!(
                "worker net fail: {} status={} disabled={}",
                email, status, disabled
            ));
            if st.flags.farming {
                let reason = if disabled {
                    "Pendaftaran email diblokir (signups_disabled)".to_string()
                } else {
                    format!("Kirim magic link gagal (HTTP {status})")
                };
                retry_farm_new_email(st, &reason);
            } else {
                let seq2 = st.flags.login_seq;
                handle_mail_error(st, seq2, format!("kirim magic link gagal (HTTP {status})"));
            }
        }
        Ev::WarpStatus(status) => {
            if st.flags.warp_status != status {
                st.flags.warp_status = status.clone();
                log(&format!("warp: {status}"));
                match status.as_str() {
                    "connected" => boot_note(st, "IP guard WARP aktif ✓"),
                    "off" => boot_note(st, "WARP belum konek — mencoba lagi"),
                    "missing" => boot_note(st, "WARP tidak terpasang (jalankan scripts/install_warp.sh)"),
                    _ => {}
                }
            }
        }
        Ev::EmailFailed { seq, err } => handle_mail_error(st, seq, err),
        Ev::EmailReady {
            seq,
            local,
            domain,
            email,
        } => {
            if seq != st.flags.login_seq {
                log(&format!("EmailReady dropped: seq={seq} cur={}", st.flags.login_seq));
                return;
            }
            let slot_ok = matches!(&st.flags.login, Some(l) if l.email.is_empty());
            if !slot_ok {
                log("EmailReady dropped: login slot busy/none");
                return;
            }
            if let Some(l) = st.flags.login.as_mut() {
                l.email = email.clone();
                l.local = local.clone();
                l.domain = domain.clone();
            }
            let cancel = Arc::new(AtomicBool::new(false));
            st.flags.cancel = cancel.clone();
            st.flags.login_target = email.clone();
            st.flags.login_started = Some(Instant::now());
            st.flags.login_status = "Mengisi email temp & mengirim magic link…".to_string();
            log(&format!("temp email: {email}"));
            boot_note(st, &format!("Email temp siap: {}", email));
            push_worker_context(st);
            attempt_begin(st, &format!("Login temp {}…", email));
            if st.flags.main_login || st.flags.farming {
                log(&format!("first_login: launching helper for {email}"));
                st.flags.login_status = "Menjalankan browser login di latar belakang…".to_string();
                st.flags.login_started = Some(Instant::now());
                boot_note(st, "Menjalankan browser login…");
                spawn_first_login(st, seq, email.clone());
                return;
            }
            let tx = st.tx.clone();
            let tx_status = tx.clone();
            thread::spawn(move || {
                let res = net::wait_magic_link(
                    &local,
                    &domain,
                    180,
                    |msg| {
                        let _ = tx_status.send(Ev::MailStatus {
                            seq,
                            text: msg.to_string(),
                        });
                    },
                    &cancel,
                );
                let out = match res {
                    Ok(net::MailFound::Link(link)) => Ev::MailLink { seq, link },
                    Ok(net::MailFound::Code(code)) => Ev::MailCode { seq, code },
                    Err(err) => Ev::MailError { seq, err },
                };
                let _ = tx.send(out);
            });
        }
        Ev::MailStatus { seq, text } => {
            if seq == st.flags.login_seq && st.flags.login.is_some() {
                log(&format!("mail: {text}"));
                st.flags.login_status = text;
            }
        }
        Ev::MailLink { seq, link } => {
            if seq == st.flags.login_seq && st.flags.login.is_some() {
                if st.flags.main_login {
                    log("magic link received -> main view navigating");
                    boot_note(st, "Link verifikasi diterima — membuka di aplikasi");
                    st.flags.login_status = "Membuka magic link…".to_string();
                    st.flags.login_started = Some(Instant::now());
                    st.view.load_uri(&link);
                } else {
                    log("magic link received -> worker navigating");
                    boot_note(st, "Link verifikasi diterima — membuka di worker");
                    st.flags.login_status = "Membuka magic link di latar belakang…".to_string();
                    st.flags.login_started = Some(Instant::now());
                    st.farm_view.load_uri(&link);
                }
            }
        }
        Ev::MailCode { seq, code } => {
            if seq == st.flags.login_seq && st.flags.login.is_some() {
                log(&format!("email code received: {code}"));
                boot_note(st, &format!("Kode email diterima: {code}"));
                st.flags.login_status = format!("Kode email diterima ({code}) — mengisi otomatis…");
                let code_json = serde_json::to_string(&code).unwrap_or_else(|_| "\"\"".to_string());
                eval(
                    &st.farm_view,
                    format!("window.__crWorkerSetCode && window.__crWorkerSetCode({code_json});"),
                );
            }
        }
        Ev::MailError { seq, err } => handle_mail_error(st, seq, err),
        Ev::FirstLoginStage { seq, text } => {
            if seq == st.flags.login_seq && st.flags.login.is_some() {
                log(&format!("first_login stage: {text}"));
                st.flags.login_status = text.clone();
                attempt_stage(st, &text);
                boot_note(st, &text);
            }
        }
        Ev::FirstLoginDone {
            seq,
            email,
            ok,
            cookies,
            account_uuid,
            org_uuid,
            err,
            code,
            ua,
        } => {
            if seq != st.flags.login_seq || st.flags.login.is_none() {
                log("first_login: hasil basi/kedaluwarsa — diabaikan");
                return;
            }
            if !ok {
                log(&format!("first_login gagal: code={code} err={err}"));
                let n = st.flags.farm_attempt_no;
                let short = if code.is_empty() { err.clone() } else { code.clone() };
                boot_note(st, &format!("Akun #{n} gagal: {short}"));
                attempt_done(st, false, &format!("gagal ({short})"), true);
                if st.flags.main_login {
                    retry_main_login(st, &format!("helper gagal ({code})"));
                } else if st.flags.farming {
                    retry_farm_new_email(st, &format!("helper gagal ({code})"));
                } else {
                    handle_mail_error(st, seq, err);
                }
                return;
            }
            log(&format!(
                "first_login ok: email={email} uuid={account_uuid} org={org_uuid} cookies={}",
                cookies.len()
            ));
            let n = st.flags.farm_attempt_no;
            let background_farm = !st.flags.main_login
                && st.flags.farming
                && st.active.logged_in
                && !st.flags.farm_activate;
            if background_farm {
                attempt_done(st, true, &format!("sukses — siap di pool ✓"), false);
                log(&format!(
                    "first_login ok (background): email={email} cookies={}",
                    cookies.len()
                ));
                let is_new = save_background_account(st, &email, &account_uuid, &org_uuid, cookies);
                boot_note(st, &format!("Akun siap: {email}"));
                st.flags.login = None;
                st.flags.login_target.clear();
                st.flags.worker_cookie_pending = false;
                st.flags.worker_job = WorkerJob::None;
                st.flags.worker_started = None;
                st.flags.cancel.store(true, Ordering::Relaxed);
                st.flags.cancel = Arc::new(AtomicBool::new(false));
                if is_new {
                    log(&format!("ADDED account={email}"));
                }
                if st.flags.farm_batch > 0 {
                    st.flags.farm_batch -= 1;
                    st.flags.farm_attempts = 0;
                    log(&format!(
                        "farm queue: lanjut akun berikutnya (sisa {})",
                        st.flags.farm_batch
                    ));
                    start_farm_worker(st, false);
                } else {
                    st.flags.farming = false;
                    st.flags.autologin = false;
                    st.flags.autologin_last = Some("farm_done".to_string());
                    st.flags.login_status = format!("Selesai — {email} siap dipakai");
                    boot_note(st, "Farm selesai — akun siap di pool");
                }
                return;
            }
            attempt_done(st, true, &format!("sukses — masuk chat ✓"), false);
            st.active.email = email.clone();
            st.active.account_uuid = account_uuid.clone();
            st.active.org_uuid = org_uuid.clone();
            st.active.logged_in = true;
            // WebKit memakai UA native-nya sendiri supaya Cloudflare challenge
            // bisa lolos (UA Chromium di WebKit justru terdeteksi mismatch).
            let _ = &ua;
            save_logged_in_account(st, cookies.clone());
            st.flags.login = None;
            st.flags.login_target.clear();
            st.flags.main_login = false;
            st.flags.farming = false;
            st.flags.login_status.clear();
            st.flags.login_started = None;
            st.flags.force_new = false;
            st.flags.autologin = false;
            st.flags.autologin_last = Some("helper_ok".to_string());
            st.flags.cancel.store(true, Ordering::Relaxed);
            st.flags.cancel = Arc::new(AtomicBool::new(false));
            boot_note(st, &format!("Akun siap: {email}"));
            apply_cookies_fast(&st.cm, &st.view, cookies, &org_uuid, "https://claude.ai/new");
        }
        Ev::CfRefreshDone {
            ok,
            cookies,
            ua,
            err,
        } => {
            st.flags.cf_refreshing = false;
            if !ok || cookies.is_empty() {
                log(&format!("cf refresh gagal: {err}"));
                return;
            }
            let ua_mismatch = !ua.is_empty()
                && !st.native_ua.is_empty()
                && ua.trim() != st.native_ua.trim();
            log(&format!(
                "cf refresh ok: cookies={} ua={:?} mismatch={}",
                cookies.len(),
                ua.chars().take(64).collect::<String>(),
                ua_mismatch
            ));
            save_cf_cookies(st, &cookies);
            // Hanya cookie CF yang ditambahkan — sessionKey dan cookie akun lain
            // tidak disentuh, lalu halaman di-reload di path yang sama.
            let mut q: VecDeque<(String, String)> = VecDeque::new();
            for (k, v) in cookies.into_iter() {
                if !v.is_empty() {
                    q.push_back((k, v));
                }
            }
            let cur = st.view.uri().map(|u| u.to_string()).unwrap_or_default();
            let mut url = if cur.starts_with("https://claude.ai") {
                cur.split('?').next().unwrap_or("").trim_end_matches('/').to_string()
            } else {
                String::new()
            };
            if url.is_empty() || url.ends_with("/login") || url.ends_with("/logout") {
                url = if st.active.logged_in {
                    "https://claude.ai/new".to_string()
                } else {
                    "https://claude.ai/login".to_string()
                };
            }
            log(&format!("cf refresh: apply {} cookie cf + reload {url}", q.len()));
            let url_static: &'static str = Box::leak(url.into_boxed_str());
            add_cookie_next(
                st.cm.clone(),
                st.view.clone(),
                Rc::new(RefCell::new(q)),
                url_static,
            );
        }
    }
}

// --------------------------------------------------------------- actions / messages

fn start_session_only_load(st: &mut AppState, target_id: &str) -> Result<String, String> {
    if st.flags.switching {
        return Err("switch sedang berjalan".into());
    }
    if st.flags.farming {
        return Err("sedang farming akun".into());
    }
    if st.flags.login.is_some() {
        return Err("login sedang berjalan".into());
    }
    let target = st
        .accounts
        .iter()
        .find(|a| a.id == target_id)
        .cloned()
        .ok_or_else(|| "akun tidak ditemukan".to_string())?;
    st.flags.switching = true;
    st.flags.switch_started = Some(Instant::now());
    clear_login_fields(st);
    st.flags.login_status = format!("Memuat sesi {}…", target.email);
    let has_session = target
        .cookies
        .get("sessionKey")
        .map(|v| !v.is_empty())
        .unwrap_or(false);
    if !has_session {
        begin_worker_switch(st, target_id, "session", false);
        return Ok(target.email);
    }
    let p = PendingSwitch {
        target_id: target_id.to_string(),
        kind: "session".to_string(),
        continued: false,
        cookies: target.cookies.clone(),
        email: target.email.clone(),
        account_uuid: target.account_uuid.clone(),
        org_uuid: target.org_uuid.clone(),
        from_worker: false,
    };
    finish_pending_switch(st, &p);
    Ok(target.email)
}

fn handle_action(st: &mut AppState, v: &Value) {
    let typ = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
    if matches!(typ, "switch" | "rotate" | "farm" | "farm_many" | "capture")
        && !(st.active.logged_in && st.flags.ever_chat)
    {
        push_result(
            st,
            json!({"ok": false, "error": "Tunggu masuk chat dulu — akun belum siap"}),
        );
        return;
    }
    match typ {
        "setting" => {
            let key = v.get("key").and_then(|x| x.as_str()).unwrap_or("");
            let val = v.get("value").and_then(|x| x.as_bool()).unwrap_or(false);
            match key {
                "auto_rotate" => st.settings.auto_rotate = val,
                "carry_chat" => st.settings.carry_chat = val,
                "memory" => st.settings.memory = val,
                "uncensored" => st.settings.uncensored = val,
                _ => {}
            }
            let _ = st.store.save_settings(&st.settings);
            let settings = serde_json::to_value(&st.settings).unwrap_or(json!({}));
            push_result(
                st,
                json!({"ok": true, "type": "setting", "settings": settings}),
            );
        }
        "switch" => {
            let id = v
                .get("id")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let email = st
                .accounts
                .iter()
                .find(|a| a.id == id)
                .map(|a| a.email.clone())
                .unwrap_or_default();
            match start_switch(st, &id, "switch") {
                Ok(()) => push_result(
                    st,
                    json!({"ok": true, "type": "switch", "account": email}),
                ),
                Err(e) => push_result(st, json!({"ok": false, "error": e})),
            }
        }
        "rotate" => {
            if st.active.logged_in {
                mark_active_limited(st);
            }
            match start_rotate_action(st) {
                Ok(acc) => push_result(
                    st,
                    json!({"ok": true, "type": "rotate", "account": acc}),
                ),
                Err(e) => push_result(st, json!({"ok": false, "error": e})),
            }
        }
        "farm" | "farm_many" => {
            let count = v
                .get("count")
                .and_then(|x| x.as_u64())
                .unwrap_or(1)
                .clamp(1, 50) as u32;
            st.flags.farm_batch = count.saturating_sub(1);
            st.flags.farm_steps.clear();
            st.flags.farm_attempt_no = 0;
            match start_farm_flow(st) {
                Ok(_) => push_result(
                    st,
                    json!({"ok": true, "type": "farm", "count": count}),
                ),
                Err(e) => {
                    st.flags.farm_batch = 0;
                    push_result(st, json!({"ok": false, "error": e}))
                }
            }
        }
        "capture" => match start_capture_only(st) {
            Ok(()) => push_result(st, json!({"ok": true, "type": "capture"})),
            Err(e) => push_result(st, json!({"ok": false, "error": e})),
        },
        "sessions_list" => {
            let req_id = next_req_id();
            let q = v.get("q").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let account = v.get("account").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let since = v.get("when").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let offset = v.get("offset").and_then(|x| x.as_i64()).unwrap_or(0).max(0);
            let limit = v.get("limit").and_then(|x| x.as_i64()).unwrap_or(50).clamp(1, 200);
            if let Some(tx) = &st.db_tx {
                let _ = tx.send(DbReq::List { req_id, q, account, since, offset, limit });
            } else {
                push_sessions_event(
                    st,
                    "__crSessionsList",
                    json!({"req_id": req_id, "rows": [], "total": 0, "took_ms": 0, "error": "db belum siap"}),
                );
            }
        }
        "sessions_detail" => {
            let req_id = next_req_id();
            let cid = v.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let limit = v.get("limit").and_then(|x| x.as_i64()).unwrap_or(12).clamp(1, 100);
            let tail = v.get("tail").and_then(|x| x.as_bool()).unwrap_or(true);
            if cid.is_empty() {
                push_sessions_event(
                    st,
                    "__crSessionsDetail",
                    json!({"req_id": req_id, "conversation_id": "", "messages": [], "took_ms": 0, "error": "id kosong"}),
                );
                return;
            }
            if let Some((val, _)) = st.detail_cache.get(&cid).cloned() {
                if let Some(order_pos) = st.detail_order.iter().position(|x| x == &cid) {
                    st.detail_order.remove(order_pos);
                    st.detail_order.push_back(cid.clone());
                }
                let mut hit = val;
                if let Some(o) = hit.as_object_mut() {
                    o.insert("req_id".into(), json!(req_id));
                    o.insert("cached".into(), json!(true));
                }
                log(&format!("timing: db_query_ms=0 session_detail id={cid} cached=true"));
                push_sessions_event(st, "__crSessionsDetail", hit);
                return;
            }
            if let Some(tx) = &st.db_tx {
                let _ = tx.send(DbReq::Detail { req_id, conversation_id: cid, limit, tail });
            }
        }
        "sessions_catalog" => {
            let req_id = next_req_id();
            let limit = v.get("limit").and_then(|x| x.as_i64()).unwrap_or(60).clamp(1, 200);
            if let Some(tx) = &st.db_tx {
                let _ = tx.send(DbReq::Catalog { req_id, limit });
            }
        }
        "sessions_resolve" => {
            let req_id = next_req_id();
            let client_id = v.get("client_id").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let index = v.get("index").and_then(|x| x.as_i64()).filter(|n| *n > 0);
            let query = v.get("query").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let max_messages = v
                .get("max_messages")
                .and_then(|x| x.as_u64())
                .unwrap_or(20)
                .clamp(1, 100) as usize;
            let handoff = v.get("handoff").and_then(|x| x.as_bool()).unwrap_or(true);
            if let Some(tx) = &st.db_tx {
                let _ = tx.send(DbReq::Resolve {
                    req_id,
                    client_id,
                    index,
                    query,
                    max_messages,
                    handoff,
                });
            } else {
                push_sessions_event(
                    st,
                    "__crSessionContext",
                    json!({"client_id": client_id, "ok": false, "error": "db belum siap"}),
                );
            }
        }
        "sessions_bulk" => {
            let mode = v.get("mode").and_then(|x| x.as_str()).unwrap_or("account");
            let ids: Vec<String> = v
                .get("ids")
                .and_then(|x| x.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
                .unwrap_or_default();
            if mode == "account" {
                let accounts: Vec<String> = v
                    .get("accounts")
                    .and_then(|x| x.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
                    .unwrap_or_default();
                let mut picked: Option<String> = None;
                for aid in &accounts {
                    if st.accounts.iter().any(|a| &a.id == aid && !matches!(a.cookies.get("sessionKey").map(|v| v.as_str()), Some("") | None)) {
                        picked = Some(aid.clone());
                        break;
                    }
                }
                if picked.is_none() {
                    if let Some(a) = accounts.iter().find_map(|aid| st.accounts.iter().find(|a| &a.id == aid)) {
                        picked = Some(a.id.clone());
                    }
                }
                match picked {
                    Some(aid) => match start_session_only_load(st, &aid) {
                        Ok(email) => {
                            log(&format!("session_load (account only): {email}"));
                            push_sessions_event(
                                st,
                                "__crSessionsBulkDone",
                                json!({"ok": true, "mode": "account", "account": email, "selected": ids.len()}),
                            );
                        }
                        Err(e) => push_sessions_event(
                            st,
                            "__crSessionsBulkDone",
                            json!({"ok": false, "mode": "account", "error": e}),
                        ),
                    },
                    None => push_sessions_event(
                        st,
                        "__crSessionsBulkDone",
                        json!({"ok": false, "mode": "account", "error": "akun dari sesi terpilih tidak ditemukan di pool"}),
                    ),
                }
            } else {
                let req_id = next_req_id();
                let handoff = v.get("handoff").and_then(|x| x.as_bool()).unwrap_or(true);
                let max_messages = v
                    .get("max_messages")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(20)
                    .clamp(1, 200) as usize;
                if ids.is_empty() {
                    push_sessions_event(
                        st,
                        "__crSessionsBulkDone",
                        json!({"ok": false, "mode": "context", "error": "pilih minimal 1 sesi"}),
                    );
                    return;
                }
                if let Some(tx) = &st.db_tx {
                    let _ = tx.send(DbReq::Bulk {
                        req_id,
                        input: db::BulkInput { req_id, ids, max_messages, handoff },
                    });
                } else {
                    push_sessions_event(
                        st,
                        "__crSessionsBulkDone",
                        json!({"ok": false, "mode": "context", "error": "db belum siap"}),
                    );
                }
            }
        }
        "session_alias" => {
            let old_account_id = v.get("old_account_id").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let old_email = v.get("old_email").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let old_uuid = v.get("old_uuid").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let new_uuid = v.get("new_uuid").and_then(|x| x.as_str()).unwrap_or("").to_string();
            if new_uuid.is_empty() {
                log("session_alias: new_uuid kosong");
                return;
            }
            // resolve akun dari email supaya tidak salah atribusi setelah hot-swap
            let resolve_acc = |email: &str, fallback_id: &str, accounts: &Vec<Account>| -> (String, String) {
                if !email.is_empty() {
                    if let Some(a) = accounts.iter().find(|a| a.email == email) {
                        return (a.id.clone(), a.email.clone());
                    }
                    if fallback_id.is_empty() {
                        return (format!("email:{email}"), email.to_string());
                    }
                    return (fallback_id.to_string(), email.to_string());
                }
                (fallback_id.to_string(), String::new())
            };
            let (new_account_id, new_email) = resolve_acc(
                v.get("new_email").and_then(|x| x.as_str()).unwrap_or(""),
                v.get("new_account_id").and_then(|x| x.as_str()).unwrap_or(""),
                &st.accounts,
            );
            let new_account_id = if new_account_id.is_empty() {
                st.active.account_id.clone()
            } else {
                new_account_id
            };
            let new_email = if new_email.is_empty() {
                st.active.email.clone()
            } else {
                new_email
            };
            let (old_account_id, old_email) = resolve_acc(&old_email, &old_account_id, &st.accounts);
            if let Some(tx) = &st.db_tx {
                let req_id = next_req_id();
                let _ = tx.send(DbReq::LinkSession {
                    req_id,
                    old_account_id,
                    old_email,
                    old_uuid,
                    new_account_id,
                    new_email,
                    new_uuid,
                });
            }
        }
        _ => {}
    }
}

fn on_message(msg: &str, state: &Rc<RefCell<AppState>>) {
    let v: Value = match serde_json::from_str(msg) {
        Ok(v) => v,
        Err(_) => return,
    };
    let t = v.get("t").and_then(|x| x.as_str()).unwrap_or("");
    if t == "pick_workspace" {
        let current = v.get("current").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let view = {
            let st = state.borrow();
            st.view.clone()
        };
        let dlg = gtk::FileChooserDialog::new(
            Some("Pilih folder workspace"),
            None::<&gtk::Window>,
            gtk::FileChooserAction::SelectFolder,
        );
        dlg.add_button("Batal", gtk::ResponseType::Cancel);
        dlg.add_button("Pilih", gtk::ResponseType::Accept);
        dlg.set_default_response(gtk::ResponseType::Accept);
        let cur_path = if current.trim().is_empty() {
            std::env::var("HOME").map(std::path::PathBuf::from).unwrap_or_default()
        } else if let Some(rest) = current.trim().strip_prefix("~/") {
            std::env::var("HOME").map(|h| std::path::PathBuf::from(h).join(rest)).unwrap_or_default()
        } else {
            std::path::PathBuf::from(current.trim())
        };
        if cur_path.is_dir() {
            let _ = dlg.set_current_folder(&cur_path);
        }
        let resp = dlg.run();
        let chosen = if resp == gtk::ResponseType::Accept {
            dlg.filename().map(|f| f.to_string_lossy().to_string())
        } else {
            None
        };
        unsafe { dlg.destroy(); }
        if let Some(path) = chosen {
            log(&format!("workspace picked: {path}"));
            let path_js = serde_json::to_string(&path).unwrap_or_else(|_| "\"\"".to_string());
            eval(&view, format!("window.__crWorkspacePicked && window.__crWorkspacePicked({path_js});"));
        }
        return;
    }
    let mut st = state.borrow_mut();
    match t {
        "action" => handle_action(&mut st, &v),
        "net_fail" => {
            let email = v
                .get("email")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let status = v.get("status").and_then(|x| x.as_u64()).unwrap_or(0) as u16;
            let body = v
                .get("body")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let seq = st.flags.login_seq;
            let _ = st.tx.send(Ev::NetFail {
                seq,
                email,
                status,
                body,
            });
        }
        "need_login" => {
            if st.active.logged_in {
                let email = st.active.email.clone();
                if !email.is_empty() {
                    let mut marked = false;
                    for a in st.accounts.iter_mut() {
                        if a.email == email && a.status == "active" {
                            // saved session tidak valid -> jangan dicoba otomatis terus;
                            // tetap bisa diklik manual dari panel.
                            a.status = "dead".to_string();
                            log(&format!("session invalid -> account dead: {email}"));
                            marked = true;
                        }
                    }
                    if marked {
                        boot_note(&mut st, &format!("Sesi tidak valid: {} — pindah akun", email));
                    }
                    if let Some(a) = st.accounts.iter().find(|a| a.email == email) {
                        let id = a.id.clone();
                        if !st.flags.tried_ids.contains(&id) {
                            st.flags.tried_ids.push(id);
                        }
                    }
                    persist_accounts(&st);
                }
                st.active.logged_in = false;
                st.active.email.clear();
                st.active.account_id.clear();
                st.active.account_uuid.clear();
                st.active.org_uuid.clear();
                st.flags.last_login_trigger = None;
            }
            ensure_login(&mut st);
        }
        "login_submitted" => {
            let email = v.get("email").and_then(|x| x.as_str()).unwrap_or("");
            if !email.is_empty() {
                st.flags.login_status =
                    format!("Email terkirim — menunggu magic link untuk {email}…");
            }
        }
        "logged_in" => {
            let email = v
                .get("email")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let account_uuid = v
                .get("account_uuid")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let org_uuid = v
                .get("org_uuid")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            handle_logged_in(&mut st, email, account_uuid, org_uuid);
        }
        "limit" => {
            let reason = v
                .get("reason")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let reset_at = v
                .get("reset_at")
                .and_then(|x| x.as_u64())
                .map(|t| if t > 1_000_000_000_000 { t / 1000 } else { t });
            handle_limit(&mut st, &reason, reset_at);
        }
        "usage" => {
            let tokens = v.get("tokens").and_then(|x| x.as_u64()).unwrap_or(0);
            if tokens > 0 {
                let now_ep = store::now_epoch();
                let email = st.active.email.clone();
                let mut changed = false;
                for a in st.accounts.iter_mut() {
                    if a.email == email {
                        if a.usage_window == 0
                            || now_ep.saturating_sub(a.usage_window) >= LIMIT_COOLDOWN_SECS
                        {
                            a.usage_window = now_ep;
                            a.usage_5h = 0;
                        }
                        a.usage_5h = a.usage_5h.saturating_add(tokens);
                        changed = true;
                    }
                }
                if changed {
                    persist_accounts(&mut st);
                    log(&format!("usage +{tokens} tok akun {email}"));
                }
            }
        }
        "chat_ready" => {
            if !st.flags.ever_chat {
                st.flags.ever_chat = true;
                log("main entered chat");
            }
        }
        "session_sync" => {
            let items: Vec<Value> = v
                .get("items")
                .and_then(|x| x.as_array())
                .cloned()
                .unwrap_or_default();
            if items.is_empty() {
                return;
            }
            let email = v
                .get("email")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let email = if email.is_empty() {
                st.active.email.clone()
            } else {
                email
            };
            // Atribusi berdasarkan email sync (bisa saja sync milik akun lama
            // yang selesai setelah hot-swap) — bukan selalu st.active.
            let account_id = st
                .accounts
                .iter()
                .find(|a| a.email == email)
                .map(|a| a.id.clone())
                .unwrap_or_else(|| {
                    if email == st.active.email && !st.active.account_id.is_empty() {
                        st.active.account_id.clone()
                    } else if email.is_empty() {
                        st.active.account_id.clone()
                    } else {
                        format!("email:{email}")
                    }
                });
            if let Some(tx) = &st.db_tx {
                let _ = tx.send(DbReq::SyncBatch {
                    req_id: next_req_id(),
                    account_id,
                    email,
                    items,
                });
            }
        }
        "session_loaded" => {
            let idx = v.get("index").and_then(|x| x.as_u64()).unwrap_or(0);
            let name = v.get("name").and_then(|x| x.as_str()).unwrap_or("");
            let chars = v.get("chars").and_then(|x| x.as_u64()).unwrap_or(0);
            log(&format!("session context loaded #{idx} {name:?} chars={chars}"));
        }
        "memory_capture" => handle_memory_capture(&mut st, &v),
        "memory_import" => {
            let transcript = v
                .get("transcript")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if !transcript.is_empty() {
                let opt = |k: &str| {
                    v.get(k)
                        .and_then(|x| x.as_str())
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string())
                };
                let mem = store::Memory {
                    transcript,
                    chars: 0,
                    saved_at: None,
                    from_email: opt("from_email"),
                    org_uuid: None,
                    uuid: opt("uuid"),
                    name: opt("name"),
                    conversation_updated_at: opt("updated_at"),
                };
                let saved = st.store.save_memory(mem);
                st.store.save_last_chat(&saved.transcript, &saved);
                st.memory = saved;
                st.memory_dirty = true;
                push_state(&mut st);
                log(&format!("memory imported: {} chars", st.memory.chars));
            }
        }
        "fs_tool" => {
            let id = v.get("id").cloned().unwrap_or(Value::Null);
            let args = v.get("args").cloned().unwrap_or_else(|| v.clone());
            let workspace = v
                .get("workspace")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            log(&format!(
                "fs_tool id={} op={} ws={:?}",
                id,
                args.get("op").and_then(|x| x.as_str()).unwrap_or("?"),
                workspace
            ));
            let (ftx, frx) = mpsc::channel::<String>();
            let args_cl = args.clone();
            std::thread::spawn(move || {
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    tools::handle_with_workspace(&args_cl, &workspace)
                }))
                .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"tool panic\"}".to_string());
                let _ = ftx.send(res);
            });
            let view_fs = st.view.clone();
            let id_js = serde_json::to_string(&id).unwrap_or_else(|_| "null".to_string());
            glib::timeout_add_local(Duration::from_millis(15), move || match frx.try_recv() {
                Ok(res) => {
                    let res_js = serde_json::to_string(&res).unwrap_or_else(|_| "\"{}\"".to_string());
                    eval(
                        &view_fs,
                        format!(
                            "window.__crToolResult && window.__crToolResult({}, {});",
                            id_js, res_js
                        ),
                    );
                    glib::ControlFlow::Break
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    eval(
                        &view_fs,
                        format!(
                            "window.__crToolResult && window.__crToolResult({}, '{{\"ok\":false,\"error\":\"tool worker mati\"}}');",
                            id_js
                        ),
                    );
                    glib::ControlFlow::Break
                }
            });
        }
        "enter_chat" => {
            let cur = st.view.uri().map(|s| s.to_string()).unwrap_or_default();
            if cur.trim_end_matches('/').ends_with("/new") {
                log(&format!("enter_chat: already at {cur} -> skip reload"));
            } else {
                log("enter_chat -> load /new");
                st.view.load_uri("https://claude.ai/new");
            }
        }
        "record" => {
            if let Some(step) = v.get("step") {
                let stage = step.get("stage").and_then(|x| x.as_str()).unwrap_or("");
                let ty = step.get("type").and_then(|x| x.as_str()).unwrap_or("");
                let sel = step
                    .get("selector")
                    .and_then(|x| x.as_str())
                    .unwrap_or("");
                log(&format!("record step: {stage} {ty} {sel:?}"));
                push_record_step(&mut st, step.clone());
            }
        }
        "page_state" => {
            let ch = v.get("challenge").and_then(|x| x.as_bool()).unwrap_or(false);
            st.page_challenge = ch;
            let href = v.get("href").and_then(|x| x.as_str()).unwrap_or("");
            let title = v.get("title").and_then(|x| x.as_str()).unwrap_or("");
            let text = v.get("text").and_then(|x| x.as_str()).unwrap_or("");
            let key = format!("{href}|{title}|{text}");
            if key != st.last_page_log {
                st.last_page_log = key;
                log(&format!(
                    "page_state href={} title={:?} challenge={} text={:?}",
                    href.chars().take(90).collect::<String>(),
                    title,
                    ch,
                    text
                ));
            }
        }
        "replay_click" => {
            let w = st.view.allocated_width().max(1) as f64;
            let h = st.view.allocated_height().max(1) as f64;
            let x = match v.get("fx").and_then(|x| x.as_f64()) {
                Some(fx) => fx * w,
                None => v.get("x").and_then(|x| x.as_f64()).unwrap_or(0.0),
            };
            let y = match v.get("fy").and_then(|x| x.as_f64()) {
                Some(fy) => fy * h,
                None => v.get("y").and_then(|x| x.as_f64()).unwrap_or(0.0),
            };
            log(&format!("replay_click at ({x:.0},{y:.0})"));
            synth_click(&st.view, x, y);
        }
        "jslog" => {
            let msg = v.get("msg").and_then(|x| x.as_str()).unwrap_or("");
            log(&format!("jslog: {msg}"));
        }
        "hello" => {
            let href = v.get("href").and_then(|x| x.as_str()).unwrap_or("");
            log(&format!("renderer ready: {href}"));
            // Fresh document (navigation/reload): force a full UI state push.
            st.last_state_json.clear();
            push_state(&mut *st);
            if std::env::var("CR_UI_TEST").map(|v| v == "1").unwrap_or(false) {
                let stt = state.clone();
                glib::timeout_add_local_once(Duration::from_millis(6000), move || {
                    let st = stt.borrow();
                    eval(&st.view, r#"(function(){
  try {
    var f=document.querySelector('#cr-fab'); if(f) f.click();
    setTimeout(function(){
      try {
        var p=document.querySelector('#cr-panel');
        var rows=document.querySelectorAll('#cr-panel .ag-acc');
        var farm=document.querySelector('#cr-farm');
        var cnt=document.querySelector('#cr-farm-count');
        var rot=document.querySelector('#cr-rotate');
        console.log('[cr] TEST panel', p?p.className:'none', 'accs='+rows.length, 'farmDisabled='+(farm?farm.disabled:'?'), 'count='+(cnt?cnt.value:'?'), 'rotDisabled='+(rot?rot.disabled:'?'));
        console.log('[cr] TEST panel text', p?p.innerText.replace(/\s+/g,' ').slice(0,300):'');
        if(f) f.click();
        var sf=document.querySelector('#cr-sess-fab'); if(sf) sf.click();
        setTimeout(function(){
          try {
            var s=document.querySelector('#cr-sessions');
            var sr=document.querySelectorAll('#cr-sessions .cr-srow');
            var sm=document.querySelector('#cr-smsg');
            console.log('[cr] TEST drawer', s?s.className:'none', 'rows='+sr.length, 'msg='+(sm?sm.innerText.slice(0,80):''));
            var x=document.querySelector('#cr-sx'); if(x) x.click();
          } catch(e){ console.log('[cr] TEST drawer err', String(e)); }
        }, 1200);
      } catch(e){ console.log('[cr] TEST panel err', String(e)); }
    }, 700);
  } catch(e){ console.log('[cr] TEST err', String(e)); }
})();"#.to_string());
                });
            }
            let cat = st.catalog_json.clone();
            if cat.get("rows").and_then(|x| x.as_array()).map(|a| !a.is_empty()).unwrap_or(false) {
                push_sessions_event(&st, "__crSetCatalog", cat);
            }
        }
        "perf" => {
            let name = v.get("name").and_then(|x| x.as_str()).unwrap_or("render");
            let ms = v.get("ms").and_then(|x| x.as_f64()).unwrap_or(0.0);
            let view = v.get("view").and_then(|x| x.as_str()).unwrap_or("main");
            log(&format!("timing: {name}={:.1}ms view={view}", ms));
        }
        "diag" => {
            let kind = v.get("kind").and_then(|x| x.as_str()).unwrap_or("");
            let status = v.get("status").and_then(|x| x.as_u64()).unwrap_or(0);
            let len = v.get("len").and_then(|x| x.as_u64()).unwrap_or(0);
            let head = v.get("head").and_then(|x| x.as_str()).unwrap_or("");
            let err = v.get("err").and_then(|x| x.as_str()).unwrap_or("");
            log(&format!("diag kind={kind} status={status} len={len} err={err} head={head:?}"));
        }
        "page_state" => {
            let href = v.get("href").and_then(|x| x.as_str()).unwrap_or("");
            let title = v.get("title").and_then(|x| x.as_str()).unwrap_or("");
            let text = v.get("text").and_then(|x| x.as_str()).unwrap_or("");
            let frames = v.get("frames").and_then(|x| x.as_u64()).unwrap_or(0);
            log(&format!("page_state href={} title={:?} frames={} text={:?}", href, title, frames, text));
        }
        "cf_stuck" => {
            let href = v.get("href").and_then(|x| x.as_str()).unwrap_or("");
            log(&format!("main cf_stuck: {}", href.chars().take(90).collect::<String>()));
            if st.flags.main_login {
                retry_main_login(&mut st, "Verifikasi Cloudflare macet");
            } else if st.flags.cf_refreshing {
                log("cf_stuck: refresh CF sedang berjalan");
            } else {
                spawn_cf_refresh(&mut st);
            }
        }
        _ => {}
    }
}

fn push_record_step(st: &mut AppState, step: Value) {
    let is_input = step.get("type").and_then(|x| x.as_str()) == Some("input");
    let same_as_last = st
        .recipe
        .last()
        .map(|l| {
            l.get("type") == step.get("type")
                && l.get("selector") == step.get("selector")
                && l.get("stage") == step.get("stage")
        })
        .unwrap_or(false);
    if same_as_last {
        if let Some(last) = st.recipe.last_mut() {
            *last = step;
        }
    } else {
        st.recipe.push(step);
    }
    if st.recipe.len() > 160 {
        let drop = st.recipe.len() - 160;
        st.recipe.drain(0..drop);
    }
    let p = st.store_path_cf().with_file_name("recipe.json");
    if let Ok(sj) = serde_json::to_string_pretty(&st.recipe) {
        let _ = std::fs::write(p, sj);
    }
}

fn on_worker_message(msg: &str, state: &Rc<RefCell<AppState>>) {
    let v: Value = match serde_json::from_str(msg) {
        Ok(v) => v,
        Err(_) => return,
    };
    let t = v.get("t").and_then(|x| x.as_str()).unwrap_or("");
    let mut st = state.borrow_mut();
    match t {
        "hello" => {
            let href = v.get("href").and_then(|x| x.as_str()).unwrap_or("");
            log(&format!("worker ready: {}", href.chars().take(120).collect::<String>()));
            push_worker_context(&st);
        }
        "login_submitted" => {
            let email = v.get("email").and_then(|x| x.as_str()).unwrap_or("");
            if st.flags.login.is_some() && !email.is_empty() {
                st.flags.login_status =
                    format!("Email terkirim — menunggu magic link untuk {email}…");
            }
        }
        "logged_in" => {
            let email = v
                .get("email")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let account_uuid = v
                .get("account_uuid")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let org_uuid = v
                .get("org_uuid")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            handle_worker_logged_in(&mut st, email, account_uuid, org_uuid);
        }
        "need_login" => {
            if matches!(st.flags.worker_job, WorkerJob::Switch { .. }) {
                let href = v.get("href").and_then(|x| x.as_str()).unwrap_or("");
                log(&format!("worker need_login: {}", href.chars().take(90).collect::<String>()));
                handle_worker_switch_fail(&mut st, "sesi akun tidak valid");
            }
        }
        "diag_ua" => {
            let ua = v.get("ua").and_then(|x| x.as_str()).unwrap_or("");
            log(&format!("view UA actual: {ua}"));
        }
        "cf_stuck" => {
            let href = v.get("href").and_then(|x| x.as_str()).unwrap_or("");
            log(&format!("worker cf_stuck: {}", href.chars().take(90).collect::<String>()));
            if st.flags.main_login {
                retry_main_login(&mut st, "Verifikasi Cloudflare macet");
            }
        }
        "wlog" => {
            let m = v.get("m").and_then(|x| x.as_str()).unwrap_or("");
            log(&format!("worker js: {}", m.chars().take(200).collect::<String>()));
        }
        "page_state" => {
            if !st.flags.worker_cookie_pending {
                let href = v.get("href").and_then(|x| x.as_str()).unwrap_or("");
                let title = v.get("title").and_then(|x| x.as_str()).unwrap_or("");
                let text = v.get("text").and_then(|x| x.as_str()).unwrap_or("");
                let ch = v.get("challenge").and_then(|x| x.as_bool()).unwrap_or(false);
                let inputs = v.get("inputs").and_then(|x| x.as_str()).unwrap_or("");
                let key = format!("{href}|{title}|{ch}|{text}|{inputs}");
                if key != st.last_worker_log {
                    st.last_worker_log = key;
                    log(&format!(
                        "worker state href={} title={:?} challenge={} text={:?} inputs=[{}]",
                        href.chars().take(90).collect::<String>(),
                        title,
                        ch,
                        text.chars().take(100).collect::<String>(),
                        inputs.chars().take(160).collect::<String>()
                    ));
                }
            }
        }
        _ => {}
    }
}

fn maybe_auto_retry(st: &mut AppState) {
    if st.flags.warp_rotating {
        return;
    }
    if !st.startup_done
        || st.active.logged_in
        || st.flags.switching
        || st.flags.farming
        || st.flags.memory_capturing
        || st.flags.login.is_some()
    {
        return;
    }
    let uri = st.view.uri().map(|s| s.to_string()).unwrap_or_default();
    if uri.starts_with("https://claude.ai/") && !uri.contains("/login") && !uri.contains("/logout") {
        return;
    }
    if !uri.contains("/login") && !uri.contains("/logout") {
        let grace_ok = st
            .flags
            .startup_at
            .map(|t| t.elapsed() > Duration::from_secs(3))
            .unwrap_or(true);
        if !grace_ok {
            return;
        }
    }
    let ok = st
        .flags
        .last_login_trigger
        .map(|t| t.elapsed() > Duration::from_millis(800))
        .unwrap_or(true);
    if ok {
        ensure_login(st);
    }
}

fn drain_events(st: &mut AppState, rx: &Receiver<Ev>) -> bool {
    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    let had_events = !events.is_empty();
    for ev in events {
        handle_event(st, ev);
    }
    if st.flags.memory_capturing {
        if let Some(t) = st.flags.capture_started {
            if t.elapsed() > Duration::from_secs(10) {
                log("capture timeout -> continue");
                finish_capture(st, None);
            }
        }
    }
    if matches!(st.flags.worker_job, WorkerJob::Switch { .. }) {
        if let Some(t) = st.flags.worker_started {
            if t.elapsed() > Duration::from_secs(150) {
                log("switch worker timeout");
                handle_worker_switch_fail(st, "timeout memuat akun");
            }
        }
    }
    if st.flags.login.is_some() {
        if let Some(t) = st.flags.login_started {
            let limit = if st.flags.farming { 210 } else { 240 };
            if t.elapsed() > Duration::from_secs(limit) {
                let seq = st.flags.login_seq;
                handle_mail_error(st, seq, "timeout menunggu login selesai".to_string());
            }
        }
    }
    had_events
}

// --------------------------------------------------------------- ui bootstrap

fn build_ui(app: &Application) {
    let data_root = std::env::var("CLAUDE_RUST_DATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data"));
    let _ = std::fs::create_dir_all(&data_root);
    let store = Store::new(data_root.clone());
    let accounts = store.load_accounts();
    let settings = store.load_settings();
    let memory = store.load_memory();
    let memory_dirty = !memory.transcript.is_empty();
    log(&format!(
        "data_root={} accounts={} memory_chars={}",
        data_root.display(),
        accounts.len(),
        memory.transcript.len()
    ));

    let web_root = data_root.join(".webview");
    let _ = std::fs::create_dir_all(web_root.join("data"));
    let _ = std::fs::create_dir_all(web_root.join("cache"));
    let wdm = WebsiteDataManager::builder()
        .base_data_directory(web_root.join("data").to_string_lossy().to_string())
        .base_cache_directory(web_root.join("cache").to_string_lossy().to_string())
        .build();
    let context = WebContext::with_website_data_manager(&wdm);
    let cm = wdm.cookie_manager().expect("cookie manager");
    cm.set_accept_policy(CookieAcceptPolicy::Always);
    cm.set_persistent_storage(
        web_root.join("cookies.sqlite").to_string_lossy().as_ref(),
        CookiePersistentStorage::Sqlite,
    );
    let cf_path = data_root.join("cf_cookies.json");
    let mut last_good_cf: BTreeMap<String, String> = std::fs::read_to_string(&cf_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    // Fresh Cloudflare clearance from a real Chromium (cf_bundle.json: ua + cookies).
    // cf_clearance is bound to IP + User-Agent, so the WebView must use the same UA.
    let mut cf_ua = String::new();
    let bundle_path = data_root.join("cf_bundle.json");
    if let Some(v) = std::fs::read_to_string(&bundle_path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
    {
        cf_ua = v
            .get("ua")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        if let Some(obj) = v.get("cookies").and_then(|x| x.as_object()) {
            for (k, val) in obj {
                if let Some(sv) = val.as_str() {
                    if !sv.is_empty() {
                        // cf_cookies.json (lebih baru) menang atas bundle lama.
                        last_good_cf
                            .entry(k.clone())
                            .or_insert_with(|| sv.to_string());
                    }
                }
            }
        }
        log(&format!(
            "cf_bundle: loaded ua={} cookies={}",
            if cf_ua.is_empty() { "native" } else { "chromium" },
            last_good_cf.len()
        ));
    }
    let recipe_path = data_root.join("recipe.json");
    let recipe: Vec<Value> = std::fs::read_to_string(&recipe_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    log(&format!(
        "loaded cf_cookies={} recipe_steps={}",
        last_good_cf.len(),
        recipe.len()
    ));

    let ucm = UserContentManager::new();
    let pack_js = include_str!("../assets/prompt_pack.js");
    let inject_js = include_str!("../assets/ui_inject.js");
    let style_css = include_str!("../assets/ui_style.css");
    let pack_script = UserScript::new(
        pack_js,
        UserContentInjectedFrames::TopFrame,
        UserScriptInjectionTime::Start,
        &[],
        &[],
    );
    let no_inject = std::env::var("CR_NO_INJECT").map(|v| v == "1").unwrap_or(false);
    let no_ui = std::env::var("CR_NO_UI").map(|v| v == "1").unwrap_or(false);
    let no_css = std::env::var("CR_NO_CSS").map(|v| v == "1").unwrap_or(false);
    if no_inject {
        log("DEBUG: CR_NO_INJECT=1 -> skip ui/prompt scripts + css");
    } else {
        ucm.add_script(&pack_script);
        if no_ui {
            log("DEBUG: CR_NO_UI=1 -> skip ui_inject.js");
        } else {
            let flags = std::env::var("CR_UI_FLAGS").unwrap_or_default();
            let ui_src = if flags.is_empty() {
                inject_js.to_string()
            } else {
                let mut parts: Vec<String> = Vec::new();
                for f in flags.split(',') {
                    let f = f.trim();
                    if !f.is_empty() {
                        parts.push(format!("\"{}\":true", f));
                    }
                }
                log(&format!("DEBUG: CR_UI_FLAGS={:?}", parts));
                format!("window.__CR_FLAGS = {{{}}};
{}", parts.join(","), inject_js)
            };
            let themes_json = include_str!("../assets/theme_catalog.json");
            let ui_src = format!("window.__CR_THEMES = {};\n{}", themes_json, ui_src);
            let script = UserScript::new(
                &ui_src,
                UserContentInjectedFrames::TopFrame,
                UserScriptInjectionTime::Start,
                &[],
                &[],
            );
            ucm.add_script(&script);
        }
        if no_css {
            log("DEBUG: CR_NO_CSS=1 -> skip ui_style.css");
        } else {
            let sheet = UserStyleSheet::new(
                style_css,
                UserContentInjectedFrames::TopFrame,
                UserStyleLevel::User,
                &[],
                &[],
            );
            ucm.add_style_sheet(&sheet);
        }
    }
    if !ucm.register_script_message_handler("cr") {
        log("WARN: register_script_message_handler failed");
    }

    let view = WebView::new_with_context_and_user_content_manager(&context, &ucm);
    let mut native_ua = String::new();
    if let Some(s) = WebViewExt::settings(&view) {
        s.set_enable_javascript_markup(true);
        s.set_enable_smooth_scrolling(true);
        s.set_enable_accelerated_2d_canvas(true);
        s.set_enable_webgl(true);
        s.set_enable_mediasource(true);
        s.set_enable_page_cache(true);
        s.set_hardware_acceleration_policy(webkit2gtk::HardwareAccelerationPolicy::OnDemand);
        if std::env::var("CLAUDE_RUST_CONSOLE").is_ok() {
            s.set_enable_write_console_messages_to_stdout(true);
        }
        // Keep WebKit's native UA by default: the cf bundle is requested with the
        // same WebKit UA, so the app doesn't get a Chrome UA without Chrome APIs.
        let force_ua = std::env::var("CR_CF_UA").map(|v| v == "1").unwrap_or(false);
        if !cf_ua.is_empty() && force_ua {
            s.set_user_agent(Some(&cf_ua));
            native_ua = cf_ua.clone();
            log("cf_bundle: main view UA = bundle");
        } else {
            native_ua = s.user_agent().map(|u| u.to_string()).unwrap_or_default();
            log(&format!("cf_bundle: native UA {:?}", s.user_agent()));
        }
    }
    view.connect_web_process_terminated(|wv, reason| {
        log(&format!("main web process terminated ({reason:?}); reloading"));
        let target = wv
            .uri()
            .map(|u| u.to_string())
            .filter(|u| u.starts_with("https://claude.ai"))
            .unwrap_or_else(|| "https://claude.ai/new".to_string());
        wv.load_uri(&target);
    });
    // Keep target="_blank" / window.open links inside Claude Rust instead of opening external Chrome.
    view.connect_create(|wv, action| {
        if let Some(req) = action.request() {
            if let Some(uri) = webkit2gtk::URIRequestExt::uri(&req) {
                let u = uri.to_string();
                if u.starts_with("http://") || u.starts_with("https://") {
                    log(&format!("in-app link: loading {u}"));
                    wv.load_uri(&u);
                }
            }
        }
        None
    });

    // hidden/offscreen background worker for temp-account login + onboarding
    let farm_root = web_root.join("farm");
    let _ = std::fs::create_dir_all(farm_root.join("data"));
    let _ = std::fs::create_dir_all(farm_root.join("cache"));
    let farm_wdm = WebsiteDataManager::builder()
        .base_data_directory(farm_root.join("data").to_string_lossy().to_string())
        .base_cache_directory(farm_root.join("cache").to_string_lossy().to_string())
        .build();
    let farm_context = WebContext::with_website_data_manager(&farm_wdm);
    let farm_cm = farm_wdm.cookie_manager().expect("farm cookie manager");
    farm_cm.set_accept_policy(CookieAcceptPolicy::Always);
    let farm_ucm = UserContentManager::new();
    let worker_js = include_str!("../assets/ui_worker.js");
    let wscript = UserScript::new(
        worker_js,
        UserContentInjectedFrames::TopFrame,
        UserScriptInjectionTime::Start,
        &[],
        &[],
    );
    farm_ucm.add_script(&wscript);
    if !farm_ucm.register_script_message_handler("crw") {
        log("WARN: register farm handler crw failed");
    }
    let farm_view = WebView::new_with_context_and_user_content_manager(&farm_context, &farm_ucm);
    if let Some(s) = WebViewExt::settings(&farm_view) {
        s.set_enable_javascript_markup(true);
        s.set_enable_webgl(true);
        s.set_enable_webaudio(false);
        s.set_enable_mediasource(false);
        s.set_enable_smooth_scrolling(false);
        s.set_enable_page_cache(false);
        if !cf_ua.is_empty() && std::env::var("CR_CF_UA").map(|v| v == "1").unwrap_or(false) {
            s.set_user_agent(Some(&cf_ua));
        }
    }
    farm_view.set_is_muted(true);
    farm_view.set_size_request(1280, 900);
    farm_view.load_uri("about:blank");
    let farm_window = OffscreenWindow::new();
    farm_window.set_default_size(1280, 900);
    farm_window.add(&farm_view);
    farm_window.show_all();

    let window = ApplicationWindow::builder()
        .application(app)
        .title("Claude (Rust)")
        .default_width(1440)
        .default_height(900)
        .build();
    window.add(&view);

    let (tx, rx) = mpsc::channel::<Ev>();
    let (db_tx, db_rx) = mpsc::channel::<DbReq>();
    let state = Rc::new(RefCell::new(AppState {
        store,
        accounts,
        settings,
        memory,
        active: ActiveState::default(),
        flags: AppFlags::default(),
        view: view.clone(),
        cm: cm.clone(),
        farm_view: farm_view.clone(),
        farm_cm: farm_cm.clone(),
        farm_window,
        tx,
        memory_dirty,
        last_state_json: String::new(),
        last_good_cf,
        native_ua,
        recipe,
        page_challenge: false,
        startup_done: false,
        last_page_log: String::new(),
        last_worker_log: String::new(),
        db_tx: Some(db_tx),
        detail_cache: std::collections::HashMap::new(),
        detail_order: VecDeque::new(),
        catalog_json: json!({"rows": [], "total": 0}),
    }));

    {
        // Background DB worker: all SQLite/file/JSON work stays off the UI thread.
        let tx_db = state.borrow().tx.clone();
        let db_root = state.borrow().store.root.clone();
        let db_accounts = state.borrow().accounts.clone();
        thread::spawn(move || {
            let t0 = Instant::now();
            let db_path = db_root.join("claude_rust.db");
            let mut db = match db::Db::open(&db_path) {
                Ok(d) => d,
                Err(e) => {
                    log(&format!("db: open gagal: {e}"));
                    return;
                }
            };
            let m = db.migrate_legacy(&db_root, &db_accounts);
            let _ = db.sync_profiles(&db_root, &db_accounts);
            log(&format!(
                "db: ready path={} migrate={} startup_ms={}",
                db_path.display(),
                m,
                t0.elapsed().as_millis()
            ));
            let prd_files = db.write_prds(&db_root);
            log(&format!("db: prds written={prd_files}"));
            match db.catalog(60) {
                Ok(cat) => {
                    let _ = tx_db.send(Ev::DbCatalog {
                        req_id: 0,
                        catalog: cat,
                        took_ms: t0.elapsed().as_millis() as u64,
                        error: String::new(),
                    });
                }
                Err(e) => log(&format!("db: initial catalog gagal: {e}")),
            }
            while let Ok(req) = db_rx.recv() {
                match req {
                    DbReq::List { req_id, q, account, since, offset, limit } => {
                        let t = Instant::now();
                        let since_iso = match since.as_str() {
                            "1d" => since_days_iso(1),
                            "7d" => since_days_iso(7),
                            "30d" => since_days_iso(30),
                            other => other.to_string(),
                        };
                        match db.list_sessions(&q, &account, &since_iso, offset, limit) {
                            Ok((rows, total)) => {
                                let took = t.elapsed().as_millis() as u64;
                                let _ = tx_db.send(Ev::DbSessions {
                                    req_id,
                                    rows: Value::Array(rows),
                                    total,
                                    took_ms: took,
                                    error: String::new(),
                                });
                            }
                            Err(e) => {
                                let _ = tx_db.send(Ev::DbSessions {
                                    req_id,
                                    rows: Value::Array(Vec::new()),
                                    total: 0,
                                    took_ms: t.elapsed().as_millis() as u64,
                                    error: e,
                                });
                            }
                        }
                    }
                    DbReq::Detail { req_id, conversation_id, limit, tail } => {
                        let t = Instant::now();
                        match db.session_detail(&conversation_id, limit, tail) {
                            Ok(msgs) => {
                                let _ = tx_db.send(Ev::DbDetail {
                                    req_id,
                                    conversation_id,
                                    messages: Value::Array(msgs),
                                    took_ms: t.elapsed().as_millis() as u64,
                                    error: String::new(),
                                });
                            }
                            Err(e) => {
                                let _ = tx_db.send(Ev::DbDetail {
                                    req_id,
                                    conversation_id,
                                    messages: Value::Array(Vec::new()),
                                    took_ms: t.elapsed().as_millis() as u64,
                                    error: e,
                                });
                            }
                        }
                    }
                    DbReq::Capture {
                        account_id,
                        email,
                        uuid,
                        name,
                        updated_at,
                        transcript,
                        messages,
                        storage_json,
                    } => {
                        let t = Instant::now();
                        if !storage_json.is_empty() {
                            db.save_storage(&db_root, &account_id, &storage_json);
                        }
                        let conv_id = if uuid.trim().is_empty() {
                            format!("{account_id}:latest")
                        } else {
                            format!("{account_id}:{uuid}")
                        };
                        match db.upsert_conversation(
                            &account_id,
                            &email,
                            &uuid,
                            &name,
                            &updated_at,
                            &transcript,
                            &messages,
                            "capture",
                        ) {
                            Ok(inserted) => {
                                db.write_prd_file(&db_root, &conv_id);
                                let cat = db.catalog(60).unwrap_or_else(|_| json!({"rows": [], "total": 0}));
                                let _ = tx_db.send(Ev::DbCapture {
                                    conversation_id: conv_id,
                                    inserted,
                                    took_ms: t.elapsed().as_millis() as u64,
                                    catalog: cat,
                                });
                            }
                            Err(e) => log(&format!("db: capture gagal: {e}")),
                        }
                    }
                    DbReq::SyncProfiles { accounts } => {
                        let t = Instant::now();
                        if let Err(e) = db.sync_profiles(&db_root, &accounts) {
                            log(&format!("db: sync_profiles gagal: {e}"));
                        } else {
                            log(&format!(
                                "timing: profile_sync_ms={} accounts={}",
                                t.elapsed().as_millis(),
                                accounts.len()
                            ));
                        }
                    }
                    DbReq::Handoff { req_id, input } => {
                        let t = Instant::now();
                        match db.prepare_handoff(&input) {
                            Ok(payload) => {
                                let target_conv = format!("{}:handoff", input.to_account_id);
                                db.write_prd_file(&db_root, &target_conv);
                                let took_send = t.elapsed().as_millis() as u64;
                                log(&format!("timing: db_query_ms={took_send} handoff prepare"));
                                let _ = tx_db.send(Ev::DbHandoff {
                                    req_id,
                                    payload,
                                    took_ms: took_send,
                                    error: String::new(),
                                });
                            }
                            Err(e) => {
                                let _ = tx_db.send(Ev::DbHandoff {
                                    req_id,
                                    payload: Value::Null,
                                    took_ms: t.elapsed().as_millis() as u64,
                                    error: e,
                                });
                            }
                        }
                    }
                    DbReq::Bulk { req_id, input } => {
                        let t = Instant::now();
                        match db.bulk_context(&input) {
                            Ok(payload) => {
                                let _ = tx_db.send(Ev::DbBulk {
                                    req_id,
                                    payload,
                                    took_ms: t.elapsed().as_millis() as u64,
                                    error: String::new(),
                                });
                            }
                            Err(e) => {
                                let _ = tx_db.send(Ev::DbBulk {
                                    req_id,
                                    payload: Value::Null,
                                    took_ms: t.elapsed().as_millis() as u64,
                                    error: e,
                                });
                            }
                        }
                    }
                    DbReq::SyncBatch { req_id, account_id, email, items } => {
                        let t = Instant::now();
                        let mut conversations = 0usize;
                        let mut inserted_total = 0usize;
                        for item in items {
                            let uuid = item.get("uuid").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            let name = item.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            let updated_at = item.get("updated_at").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            let mut msgs: Vec<(String, String)> = Vec::new();
                            if let Some(arr) = item.get("messages").and_then(|x| x.as_array()) {
                                for m in arr {
                                    let role = m.get("role").and_then(|x| x.as_str()).unwrap_or("User").to_string();
                                    let content = m.get("content").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                    if !content.trim().is_empty() {
                                        msgs.push((role, content));
                                    }
                                }
                            }
                            if msgs.is_empty() {
                                continue;
                            }
                            match db.upsert_conversation(
                                &account_id,
                                &email,
                                &uuid,
                                &name,
                                &updated_at,
                                "",
                                &msgs,
                                "sync",
                            ) {
                                Ok(ins) => {
                                    conversations += 1;
                                    inserted_total += ins;
                                    let conv_id = format!("{account_id}:{uuid}");
                                    db.write_prd_file(&db_root, &conv_id);
                                }
                                Err(e) => log(&format!("db: sync {uuid} gagal: {e}")),
                            }
                        }
                        let took = t.elapsed().as_millis() as u64;
                        let cat = db.catalog(60).unwrap_or_else(|_| json!({"rows": [], "total": 0}));
                        log(&format!(
                            "timing: db_query_ms={took} sessions_sync convs={conversations} new_msgs={inserted_total}"
                        ));
                        let _ = tx_db.send(Ev::DbSyncBatch {
                            req_id,
                            conversations,
                            inserted: inserted_total,
                            catalog: cat,
                            took_ms: took,
                            error: String::new(),
                        });
                    }
                    DbReq::Catalog { req_id, limit } => {
                        let t = Instant::now();
                        match db.catalog(limit) {
                            Ok(cat) => {
                                let _ = tx_db.send(Ev::DbCatalog {
                                    req_id,
                                    catalog: cat,
                                    took_ms: t.elapsed().as_millis() as u64,
                                    error: String::new(),
                                });
                            }
                            Err(e) => {
                                let _ = tx_db.send(Ev::DbCatalog {
                                    req_id,
                                    catalog: json!({"rows": [], "total": 0}),
                                    took_ms: t.elapsed().as_millis() as u64,
                                    error: e,
                                });
                            }
                        }
                    }
                    DbReq::Resolve { req_id, client_id, index, query, max_messages, handoff } => {
                        let t = Instant::now();
                        match db.resolve_context(index, &query, max_messages, handoff) {
                            Ok(payload) => {
                                let took = t.elapsed().as_millis() as u64;
                                log(&format!(
                                    "timing: db_query_ms={took} session_resolve index={:?} q={:?}",
                                    index, query
                                ));
                                let _ = tx_db.send(Ev::DbResolve {
                                    req_id,
                                    client_id,
                                    payload,
                                    took_ms: took,
                                    error: String::new(),
                                });
                            }
                            Err(e) => {
                                let _ = tx_db.send(Ev::DbResolve {
                                    req_id,
                                    client_id,
                                    payload: Value::Null,
                                    took_ms: t.elapsed().as_millis() as u64,
                                    error: e,
                                });
                            }
                        }
                    }
                    DbReq::LinkSession {
                        req_id,
                        old_account_id,
                        old_email,
                        old_uuid,
                        new_account_id,
                        new_email,
                        new_uuid,
                    } => {
                        let t = Instant::now();
                        match db.link_conversations(
                            &old_account_id,
                            &old_email,
                            &old_uuid,
                            &new_account_id,
                            &new_email,
                            &new_uuid,
                        ) {
                            Ok(payload) => {
                                if let Some(nid) = payload.get("new_id").and_then(|x| x.as_str()) {
                                    db.write_prd_file(&db_root, nid);
                                }
                                log(&format!(
                                    "session alias: {} -> {} group={} copied={} ({}ms)",
                                    payload.get("old_id").and_then(|x| x.as_str()).unwrap_or("-"),
                                    payload.get("new_id").and_then(|x| x.as_str()).unwrap_or("-"),
                                    payload.get("group_id").and_then(|x| x.as_str()).unwrap_or("-"),
                                    payload.get("copied").and_then(|x| x.as_u64()).unwrap_or(0),
                                    t.elapsed().as_millis()
                                ));
                                let cat = db.catalog(60).unwrap_or_else(|_| json!({"rows": [], "total": 0}));
                                let _ = tx_db.send(Ev::DbCatalog {
                                    req_id,
                                    catalog: cat,
                                    took_ms: t.elapsed().as_millis() as u64,
                                    error: String::new(),
                                });
                            }
                            Err(e) => {
                                log(&format!("session alias gagal: {e}"));
                            }
                        }
                    }
                }
            }
        });
    }
    {
        let tx_warp = state.borrow().tx.clone();
        thread::spawn(move || {
            let mut last = String::new();
            loop {
                let warp_bin = std::path::Path::new("/usr/bin/warp-cli").exists()
                    || std::process::Command::new("sh")
                        .args(["-c", "command -v warp-cli"])
                        .output()
                        .map(|o| o.status.success())
                        .unwrap_or(false);
                let mut status = if !warp_bin {
                    "missing".to_string()
                } else {
                    let out = std::process::Command::new("warp-cli")
                        .args(["--accept-tos", "status"])
                        .output();
                    match out {
                        Ok(o) => {
                            let low = String::from_utf8_lossy(&o.stdout).to_lowercase();
                            if low.contains("connected") && !low.contains("disconnected") && !low.contains("not connected") {
                                "connected".to_string()
                            } else if low.contains("disconnected") || low.contains("not connected") {
                                let _ = std::process::Command::new("warp-cli")
                                    .args(["--accept-tos", "connect"])
                                    .output();
                                "off".to_string()
                            } else if low.contains("connecting") || low.contains("reconnecting") {
                                "off".to_string()
                            } else {
                                // output tidak dikenal/transien: jangan panggil connect (bisa memutus proxy)
                                "connected".to_string()
                            }
                        }
                        Err(_) => "missing".to_string(),
                    }
                };
                if status.is_empty() {
                    status = "off".to_string();
                }
                if status != last {
                    last = status.clone();
                    let _ = tx_warp.send(Ev::WarpStatus(status));
                }
                thread::sleep(Duration::from_secs(20));
            }
        });
    }

    let state_msg = state.clone();
    ucm.connect_script_message_received(Some("cr"), move |_ucm, res| {
        let txt = match res.js_value() {
            Some(v) => v.to_str().to_string(),
            None => return,
        };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            on_message(&txt, &state_msg);
        }));
    });

    let farm_state = state.clone();
    farm_ucm.connect_script_message_received(Some("crw"), move |_ucm, res| {
        let txt = match res.js_value() {
            Some(v) => v.to_str().to_string(),
            None => return,
        };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            on_worker_message(&txt, &farm_state);
        }));
    });

    let state_wload = state.clone();
    farm_view.connect_load_changed(move |_v, ev| {
        if ev == LoadEvent::Finished {
            let st = state_wload.borrow();
            let uri = st.farm_view.uri().map(|s| s.to_string()).unwrap_or_default();
            log(&format!(
                "worker loaded: {}",
                uri.chars().take(140).collect::<String>()
            ));
            push_worker_context(&st);
        }
    });

    let state_load = state.clone();
    view.connect_load_changed(move |_v, ev| {
        if ev == LoadEvent::Finished {
            let mut st = state_load.borrow_mut();
            let uri = st.view.uri().map(|s| s.to_string()).unwrap_or_default();
            log(&format!("loaded: {}", uri.chars().take(140).collect::<String>()));
            if uri.contains("/login") || uri.contains("/logout") {
                st.flags.last_login_trigger = None;
                ensure_login(&mut st);
            }
        }
    });

    let state_timer = state.clone();
    let mut ui_tick: u32 = 0;
    glib::timeout_add_local(Duration::from_millis(120), move || {
        let mut st = state_timer.borrow_mut();
        let had_events = drain_events(&mut st, &rx);
        maybe_auto_retry(&mut st);
        ui_tick = ui_tick.wrapping_add(1);
        #[cfg(debug_assertions)]
        {
            let hook = std::env::var("CLAUDE_RUST_TEST").unwrap_or_default();
            if !hook.is_empty()
                && st.flags.test_stage == 0
                && st.active.logged_in
                && !st.flags.farming
                && !st.flags.switching
                && st.flags.login.is_none()
                && !st.flags.memory_capturing
            {
                st.flags.test_stage = 1;
                log(&format!("TEST hook: triggering {hook}"));
                let res: Result<(), String> = if hook == "ui" {
                    eval(&st.view, "(function(){try{window.__crEnsure&&window.__crEnsure();var b=document.querySelector('#cr-fab');if(b)b.click();setTimeout(function(){var p=document.querySelector('#cr-panel');console.log('[cr] panel check',p?p.className:'none',p?p.querySelectorAll('.ag-acc').length:-1,p?p.innerText.replace(/\\s+/g,' ').slice(0,260):'');},500);fetch('/completion',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify({prompt:'test uncensored injection',parent_message_uuid:'00000000-0000-4000-8000-000000000000'})}).then(function(r){console.log('[cr] test fetch status',r.status);}).catch(function(e){console.log('[cr] test fetch err',e);});}catch(e){console.log('[cr] ui hook err',e);}})();".to_string());
                    Ok(())
                } else if hook == "unc" {
                    eval(&st.view, "(function(){try{fetch('/completion',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify({prompt:'test uncensored injection',parent_message_uuid:'00000000-0000-4000-8000-000000000000'})}).then(function(r){console.log('[cr] test fetch status',r.status);}).catch(function(e){console.log('[cr] test fetch err',e);});}catch(e){console.log('[cr] unc hook err',e);}})();".to_string());
                    Ok(())
                } else if hook == "rotate" {
                    start_rotate_action(&mut st).map(|_| ())
                } else if hook == "switch" {
                    let active_id = st.active.account_id.clone();
                    let target = st
                        .accounts
                        .iter()
                        .find(|a| {
                            a.id != active_id
                                && !matches!(a.status.as_str(), "dead" | "limited" | "disabled")
                                && a.cookies
                                    .get("sessionKey")
                                    .map(|v| !v.is_empty())
                                    .unwrap_or(false)
                        })
                        .map(|a| (a.id.clone(), a.email.clone()));
                    match target {
                        Some((id, email)) => {
                            log(&format!("TEST hook switch target: {email}"));
                            start_switch(&mut st, &id, "switch")
                        }
                        None => Err("tidak ada akun target".into()),
                    }
                } else {
                    start_farm_background(&mut st, hook == "farm_activate").map(|_| ())
                };
                if let Err(e) = res {
                    log(&format!("TEST hook error: {e}"));
                }
            }
        }
        if had_events || ui_tick % 20 == 1 {
            push_state(&mut st);
        }
        glib::ControlFlow::Continue
    });

    let state_click = state.clone();
    let click_gesture = gtk::GestureMultiPress::new(&view);
    click_gesture.set_button(0);
    click_gesture.connect_pressed(move |_g, _n, x, y| {
        let mut st = state_click.borrow_mut();
        if !st.page_challenge {
            return;
        }
        let w = st.view.allocated_width().max(1) as f64;
        let h = st.view.allocated_height().max(1) as f64;
        let fx = x / w;
        let fy = y / h;
        let step = json!({
            "kind": "click",
            "type": "click",
            "stage": "challenge",
            "iframe": true,
            "x": x,
            "y": y,
            "fx": fx,
            "fy": fy,
            "selector": "challenge-iframe",
            "text": "challenge",
        });
        push_record_step(&mut st, step);
        log(&format!("record step: challenge click ({fx:.3},{fy:.3})"));
    });

    view.load_uri(BOOT_URL);
    window.show_all();
    {
        let st = state.borrow();
        export_cookies(&st.cm, st.tx.clone(), true);
    }
}

fn synth_click(view: &WebView, x: f64, y: f64) {
    let Some(win) = view.window() else {
        log("synth_click: no window");
        return;
    };
    let wptr = win.to_glib_none().0;
    unsafe {
        for etype in [gtk::gdk::ffi::GDK_BUTTON_PRESS, gtk::gdk::ffi::GDK_BUTTON_RELEASE] {
            let ev = gtk::gdk::ffi::gdk_event_new(etype);
            let be = ev as *mut gtk::gdk::ffi::GdkEventButton;
            glib::gobject_ffi::g_object_ref(wptr as *mut glib::gobject_ffi::GObject);
            (*be).window = wptr;
            (*be).send_event = 1;
            (*be).time = 0;
            (*be).x = x;
            (*be).y = y;
            (*be).x_root = x;
            (*be).y_root = y;
            (*be).button = 1;
            (*be).state = 0;
            (*be).axes = std::ptr::null_mut();
            (*be).device = std::ptr::null_mut();
            gtk::gdk::ffi::gdk_event_put(ev);
            gtk::gdk::ffi::gdk_event_free(ev);
        }
    }
}

fn main() {
    // Fast/smooth defaults for WebKitGTK: software compositing avoids the
    // 100%+ WebKitWebProcess CPU spike and DMABUF off avoids the GL crash.
    // Override with CR_GPU=1 (or set the env vars yourself) to use the GPU path.
    let force_gpu = std::env::var("CR_GPU").map(|v| v == "1").unwrap_or(false);
    if !force_gpu && std::env::var_os("WEBKIT_DISABLE_COMPOSITING_MODE").is_none() {
        std::env::set_var("WEBKIT_DISABLE_COMPOSITING_MODE", "1");
    }
    if !force_gpu && std::env::var_os("LIBGL_ALWAYS_SOFTWARE").is_none() {
        std::env::set_var("LIBGL_ALWAYS_SOFTWARE", "1");
    }
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }
    // Hard single-instance guard: GTK's D-Bus activation is unreliable inside
    // AppImage/Flatpak sandboxes, so take an exclusive lock before GTK starts.
    let lock_dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_string());
    let lock_path = std::path::PathBuf::from(lock_dir).join("claude-rust.lock");
    let _lock = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)
        .or_else(|_| {
            std::fs::OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .open("/tmp/claude-rust.lock")
        });
    let lock = match _lock {
        Ok(f) => f,
        Err(_) => {
            eprintln!("[claude-rust] gagal membuat lockfile — keluar");
            return;
        }
    };
    if lock.try_lock().is_err() {
        eprintln!("[claude-rust] instance lain sudah berjalan — keluar");
        return;
    }
    let app = Application::builder()
        .application_id("local.claude.rust")
        .build();
    app.connect_activate(build_ui);
    app.run();
    drop(lock);
}
