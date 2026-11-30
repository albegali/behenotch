//! Microsoft To Do through Microsoft Graph.
//!
//! Sign-in uses the OAuth "device code" flow: BeheNotch shows a short code, the person
//! enters it on microsoft.com, and Graph hands back tokens. The refresh token is kept in
//! the macOS Keychain. Graph needs an app registration's Client ID (Azure portal, public
//! client flows allowed, delegated permission Tasks.ReadWrite), set in Settings.

use crate::mac;
use serde_json::Value;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SCOPE: &str = "offline_access User.Read Tasks.ReadWrite";
/// Microsoft's sign-in and Graph addresses (tests use a local server).
#[derive(Clone, Debug)]
struct Endpoints {
    login: String,
    graph: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Endpoints { login: "https://login.microsoftonline.com".into(), graph: "https://graph.microsoft.com/v1.0".into() }
    }
}

/// One "second" of the sign-in protocol (poll interval, code lifetime); tests run it in ms.
const SECOND: Duration = if cfg!(test) { Duration::from_millis(1) } else { Duration::from_secs(1) };
const KC_REFRESH: &str = "msgraph-refresh-token";
/// The app registration's Application (client) ID and tenant, kept in the Keychain.
pub const KC_CLIENT_ID: &str = "msgraph-client-id";
pub const KC_TENANT: &str = "msgraph-tenant";

/// (client id, tenant) from the Keychain; tenant defaults to "common".
pub fn saved_config() -> (String, String) {
    let id = mac::keychain_get(KC_CLIENT_ID).unwrap_or_default();
    let tenant = mac::keychain_get(KC_TENANT).filter(|t| !t.trim().is_empty()).unwrap_or_else(|| "common".into());
    (id, tenant)
}

/// Store (or with an empty id, remove) the app registration in the Keychain.
pub fn save_config(client_id: &str, tenant: &str) -> bool {
    let a = mac::keychain_set(KC_CLIENT_ID, client_id.trim());
    let t = if client_id.trim().is_empty() { "" } else { tenant.trim() };
    let b = mac::keychain_set(KC_TENANT, t);
    a && b
}
pub const REFRESH_EVERY: Duration = if cfg!(test) { Duration::from_millis(50) } else { Duration::from_secs(120) };

#[derive(Clone, Debug)]
pub struct Task {
    pub id: String,
    pub list_id: String,
    pub list_name: String,
    pub title: String,
    pub done: bool,
    pub important: bool,
    /// Due date as YYYY-MM-DD (Graph gives the day at midnight in the task's time zone).
    pub due: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// No Client ID set yet.
    NotSetUp,
    SignedOut,
    /// Waiting for the person to enter `code` at `url`.
    SigningIn { code: String, url: String },
    SignedIn,
    Error(String),
}

pub struct TodoState {
    pub status: Status,
    pub account: String,
    pub tasks: Vec<Task>,
    pub default_list: Option<String>,
    pub loading: bool,
    pub updated: Option<Instant>,
    /// A tick or a new task that didn't reach Microsoft (shown above the list, which stays).
    pub notice: Option<String>,
}

pub enum Cmd {
    Configure { client_id: String, tenant: String },
    SignIn,
    SignOut,
    Refresh,
    SetDone { list_id: String, task_id: String, done: bool },
    Add { title: String },
}

struct Tokens {
    access: String,
    expires: Instant,
    refresh: String,
}

fn form(url: &str, fields: &[(&str, &str)]) -> Result<Value, (String, Value)> {
    match ureq::post(url).timeout(Duration::from_secs(20)).send_form(fields) {
        Ok(r) => r.into_json::<Value>().map_err(|e| (e.to_string(), Value::Null)),
        Err(ureq::Error::Status(_, r)) => {
            let v: Value = r.into_json().unwrap_or(Value::Null);
            let code = v["error"].as_str().unwrap_or("error").to_string();
            Err((code, v))
        }
        Err(e) => Err((e.to_string(), Value::Null)),
    }
}

pub fn sample() -> Vec<Task> {
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let t = |id: &str, title: &str, done: bool, important: bool, due: Option<&str>| Task {
        id: id.into(),
        list_id: "sample".into(),
        list_name: "Tasks".into(),
        title: title.into(),
        done,
        important,
        due: due.map(|d| d.to_string()),
    };
    vec![
        t("t1", "Organize screenshots", false, false, Some(&today)),
        t("t2", "Reply to emails", true, true, Some(&today)),
        t("t3", "Review project documents", false, true, Some(&today)),
        t("t4", "Book flights for the conference", false, false, Some("2026-12-04")),
        t("t5", "Send Q3 budget to finance", false, true, None),
    ]
}

struct Worker {
    state: Arc<Mutex<TodoState>>,
    ctx: egui::Context,
    client_id: String,
    tenant: String,
    tokens: Option<Tokens>,
    ep: Endpoints,
    /// Commands that arrived while signing in, handled right after.
    deferred: std::collections::VecDeque<Cmd>,
}

impl Worker {
    fn set_status(&self, s: Status) {
        self.state.lock().unwrap().status = s;
        self.ctx.request_repaint();
    }

    fn token_url(&self) -> String {
        format!("{}/{}/oauth2/v2.0/token", self.ep.login, self.tenant)
    }

    fn refresh_with(&mut self, refresh: &str) -> bool {
        let r = form(
            &self.token_url(),
            &[("client_id", &self.client_id), ("grant_type", "refresh_token"), ("refresh_token", refresh), ("scope", SCOPE)],
        );
        match r {
            Ok(v) => {
                self.store_tokens(&v, refresh);
                true
            }
            Err((code, v)) => {
                let msg = v["error_description"].as_str().unwrap_or(&code).lines().next().unwrap_or("").to_string();
                self.tokens = None;
                if code == "invalid_grant" {
                    mac::keychain_set(KC_REFRESH, "");
                    self.set_status(Status::SignedOut);
                } else {
                    self.set_status(Status::Error(msg));
                }
                false
            }
        }
    }

    /// `used`: the refresh token this answer was asked with, kept when Microsoft sends no new one.
    fn store_tokens(&mut self, v: &Value, used: &str) {
        let access = v["access_token"].as_str().unwrap_or("").to_string();
        let refresh = v["refresh_token"]
            .as_str()
            .map(|s| s.to_string())
            .or_else(|| self.tokens.as_ref().map(|t| t.refresh.clone()).filter(|r| !r.is_empty()))
            .unwrap_or_else(|| used.to_string());
        let secs = v["expires_in"].as_u64().unwrap_or(3600);
        if !refresh.is_empty() {
            mac::keychain_set(KC_REFRESH, &refresh);
        }
        self.tokens = Some(Tokens { access, expires: Instant::now() + Duration::from_secs(secs.saturating_sub(120)), refresh });
    }

    fn access(&mut self) -> Option<String> {
        if let Some(t) = &self.tokens {
            if Instant::now() < t.expires {
                return Some(t.access.clone());
            }
        }
        let refresh = self.tokens.as_ref().map(|t| t.refresh.clone()).or_else(|| mac::keychain_get(KC_REFRESH))?;
        if self.refresh_with(&refresh) {
            self.tokens.as_ref().map(|t| t.access.clone())
        } else {
            None
        }
    }

    fn get(&mut self, path: &str) -> Result<Value, String> {
        let tok = self.access().ok_or("Not signed in")?;
        let url = if path.starts_with("http") { path.to_string() } else { format!("{}{path}", self.ep.graph) };
        ureq::get(&url)
            .timeout(Duration::from_secs(20))
            .set("Authorization", &format!("Bearer {tok}"))
            .call()
            .map_err(|e| e.to_string())?
            .into_json::<Value>()
            .map_err(|e| e.to_string())
    }

    fn send(&mut self, method: &str, path: &str, body: Value) -> Result<Value, String> {
        let tok = self.access().ok_or("Not signed in")?;
        ureq::request(method, &format!("{}{path}", self.ep.graph))
            .timeout(Duration::from_secs(20))
            .set("Authorization", &format!("Bearer {tok}"))
            .send_json(body)
            .map_err(|e| e.to_string())?
            .into_json::<Value>()
            .map_err(|e| e.to_string())
    }

    fn sign_in(&mut self, rx: &Receiver<Cmd>) {
        let url = format!("{}/{}/oauth2/v2.0/devicecode", self.ep.login, self.tenant);
        let v = match form(&url, &[("client_id", &self.client_id), ("scope", SCOPE)]) {
            Ok(v) => v,
            Err((code, v)) => {
                let msg = v["error_description"].as_str().unwrap_or(&code).lines().next().unwrap_or("").to_string();
                self.set_status(Status::Error(msg));
                return;
            }
        };
        let code = v["user_code"].as_str().unwrap_or("").to_string();
        let verify = v["verification_uri"].as_str().unwrap_or("https://microsoft.com/devicelogin").to_string();
        let device = v["device_code"].as_str().unwrap_or("").to_string();
        let mut interval = v["interval"].as_u64().unwrap_or(5);
        let deadline = Instant::now() + SECOND * v["expires_in"].as_u64().unwrap_or(900) as u32;
        self.set_status(Status::SigningIn { code, url: verify.clone() });
        mac::open_url(&verify);
        while Instant::now() < deadline {
            std::thread::sleep(SECOND * interval as u32);
            // Sign-out cancels; anything else waits until the sign-in is over.
            while let Ok(c) = rx.try_recv() {
                match c {
                    Cmd::SignOut => {
                        self.set_status(Status::SignedOut);
                        return;
                    }
                    Cmd::SignIn => {}
                    other => self.deferred.push_back(other),
                }
            }
            match form(
                &self.token_url(),
                &[("client_id", &self.client_id), ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"), ("device_code", &device)],
            ) {
                Ok(tok) => {
                    self.store_tokens(&tok, "");
                    self.set_status(Status::SignedIn);
                    self.refresh();
                    return;
                }
                Err((e, v)) => match e.as_str() {
                    "authorization_pending" => {}
                    "slow_down" => interval += 5,
                    _ => {
                        let msg = v["error_description"].as_str().unwrap_or(&e).lines().next().unwrap_or("").to_string();
                        self.set_status(Status::Error(msg));
                        return;
                    }
                },
            }
        }
        self.set_status(Status::Error("The sign-in code expired. Try again.".into()));
    }

    fn refresh(&mut self) {
        self.state.lock().unwrap().loading = true;
        self.ctx.request_repaint();
        let result = (|| -> Result<(String, Vec<Task>, Option<String>), String> {
            let me = self.get("/me?$select=displayName,mail,userPrincipalName")?;
            let account = me["mail"].as_str().or(me["userPrincipalName"].as_str()).unwrap_or("").to_string();
            let lists = self.get("/me/todo/lists")?;
            let mut tasks = Vec::new();
            let mut default_list = None;
            let mut first_list = None;
            let today = chrono::Local::now().format("%Y-%m-%d").to_string();
            for l in lists["value"].as_array().cloned().unwrap_or_default() {
                let lid = l["id"].as_str().unwrap_or("").to_string();
                let lname = l["displayName"].as_str().unwrap_or("").to_string();
                if l["wellknownListName"].as_str() == Some("defaultList") {
                    default_list = Some(lid.clone());
                }
                first_list.get_or_insert_with(|| lid.clone());
                let mut next = Some(format!("/me/todo/lists/{lid}/tasks?$top=100"));
                let mut pages = 0;
                while let Some(path) = next.take() {
                    let page = self.get(&path)?;
                    for t in page["value"].as_array().cloned().unwrap_or_default() {
                        let done = t["status"].as_str() == Some("completed");
                        let completed_today = t["completedDateTime"]["dateTime"].as_str().map(|d| d.starts_with(&today)).unwrap_or(false);
                        if done && !completed_today {
                            continue;
                        }
                        tasks.push(Task {
                            id: t["id"].as_str().unwrap_or("").to_string(),
                            list_id: lid.clone(),
                            list_name: lname.clone(),
                            title: t["title"].as_str().unwrap_or("").to_string(),
                            done,
                            important: t["importance"].as_str() == Some("high"),
                            due: t["dueDateTime"]["dateTime"].as_str().map(|d| d.chars().take(10).collect()),
                        });
                    }
                    pages += 1;
                    if pages < 5 {
                        next = page["@odata.nextLink"].as_str().map(|s| s.to_string());
                    }
                }
            }
            // New tasks go to the default list, else to the first one.
            Ok((account, tasks, default_list.or(first_list)))
        })();
        let mut s = self.state.lock().unwrap();
        s.loading = false;
        s.updated = Some(Instant::now());
        match result {
            Ok((account, tasks, default_list)) => {
                s.account = account;
                s.tasks = tasks;
                s.default_list = default_list;
                s.status = Status::SignedIn;
            }
            Err(e) => {
                if !matches!(s.status, Status::SignedOut) {
                    s.status = Status::Error(e);
                }
            }
        }
        drop(s);
        self.ctx.request_repaint();
    }
}

pub fn start(ctx: egui::Context, screenshot: bool, client_id: String, tenant: String) -> (Arc<Mutex<TodoState>>, Sender<Cmd>) {
    start_with(ctx, screenshot, client_id, tenant, Endpoints::default())
}

fn start_with(ctx: egui::Context, screenshot: bool, client_id: String, tenant: String, ep: Endpoints) -> (Arc<Mutex<TodoState>>, Sender<Cmd>) {
    let (tx, rx) = channel::<Cmd>();
    let state = Arc::new(Mutex::new(TodoState {
        status: if screenshot { Status::SignedIn } else if client_id.trim().is_empty() { Status::NotSetUp } else { Status::SignedOut },
        account: if screenshot { "you@example.com".into() } else { String::new() },
        tasks: if screenshot { sample() } else { Vec::new() },
        default_list: None,
        loading: false,
        updated: None,
        notice: None,
    }));
    if screenshot {
        return (state, tx);
    }
    let st = state.clone();
    std::thread::spawn(move || {
        let mut w = Worker { state: st, ctx, client_id: client_id.trim().to_string(), tenant: if tenant.trim().is_empty() { "common".into() } else { tenant.trim().to_string() }, tokens: None, ep, deferred: Default::default() };
        // Already signed in on an earlier run?
        if !w.client_id.is_empty() && mac::keychain_get(KC_REFRESH).is_some() {
            w.refresh();
        }
        loop {
            let cmd = match w.deferred.pop_front() {
                Some(c) => Some(c),
                None => match rx.recv_timeout(REFRESH_EVERY) {
                    Ok(c) => Some(c),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                    Err(_) => return,
                },
            };
            match cmd {
                None | Some(Cmd::Refresh) => {
                    if w.tokens.is_some() || (!w.client_id.is_empty() && mac::keychain_get(KC_REFRESH).is_some()) {
                        w.refresh();
                    }
                }
                Some(Cmd::Configure { client_id, tenant }) => {
                    let changed = client_id.trim() != w.client_id;
                    w.client_id = client_id.trim().to_string();
                    w.tenant = if tenant.trim().is_empty() { "common".into() } else { tenant.trim().to_string() };
                    if changed {
                        w.tokens = None;
                        mac::keychain_set(KC_REFRESH, "");
                        w.set_status(if w.client_id.is_empty() { Status::NotSetUp } else { Status::SignedOut });
                    }
                }
                Some(Cmd::SignIn) => {
                    if w.client_id.is_empty() {
                        w.set_status(Status::NotSetUp);
                    } else {
                        w.sign_in(&rx);
                    }
                }
                Some(Cmd::SignOut) => {
                    w.tokens = None;
                    mac::keychain_set(KC_REFRESH, "");
                    let mut s = w.state.lock().unwrap();
                    s.tasks.clear();
                    s.account.clear();
                    s.notice = None;
                    s.status = if w.client_id.is_empty() { Status::NotSetUp } else { Status::SignedOut };
                    drop(s);
                    w.ctx.request_repaint();
                }
                Some(Cmd::SetDone { list_id, task_id, done }) => {
                    let body = serde_json::json!({ "status": if done { "completed" } else { "notStarted" } });
                    let r = w.send("PATCH", &format!("/me/todo/lists/{list_id}/tasks/{task_id}"), body);
                    w.state.lock().unwrap().notice = r.err().map(|e| format!("The task couldn't be updated ({e})."));
                    w.refresh();
                }
                Some(Cmd::Add { title }) => {
                    let list = w.state.lock().unwrap().default_list.clone();
                    match list {
                        Some(l) => {
                            let r = w.send("POST", &format!("/me/todo/lists/{l}/tasks"), serde_json::json!({ "title": title }));
                            w.state.lock().unwrap().notice = r.err().map(|e| format!("\"{title}\" couldn't be added ({e})."));
                            w.refresh();
                        }
                        None => {
                            w.state.lock().unwrap().notice = Some(format!("\"{title}\" couldn't be added: no To Do list was found."));
                            w.ctx.request_repaint();
                        }
                    }
                }
            }
        }
    });
    (state, tx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mac::fake;
    use crate::weather::tests::{serve, Server};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// Microsoft's sign-in and Graph, as far as BeheNotch uses them. Tenants pick the
    /// sign-in story: "common" succeeds after a wait, "deny" is refused, "slow" never ends,
    /// "bad" has no such app. Refresh tokens: R-ok works, R-bad is revoked, R-err fails.
    fn microsoft(no_default_list: Arc<AtomicBool>, me: Arc<std::sync::OnceLock<String>>) -> Server {
        let polls = Arc::new(AtomicUsize::new(0));
        serve(move |method, path, body| {
            let me = me.get().cloned().unwrap_or_default();
            let today = chrono::Local::now().format("%Y-%m-%d").to_string();
            let json = |s: &str| (200, s.to_string());
            let err = |status: u16, code: &str, desc: &str| (status, serde_json::json!({ "error": code, "error_description": desc }).to_string());
            match (method, path) {
                ("POST", p) if p.ends_with("/devicecode") => {
                    if p.starts_with("/bad/") {
                        err(400, "invalid_client", "AADSTS700016: App not found.\nTrace id: x")
                    } else {
                        let expires = if p.starts_with("/slow/") { 30 } else { 900 };
                        json(&format!(r#"{{"user_code":"ABC-123","verification_uri":"https://microsoft.com/devicelogin","device_code":"D1","interval":1,"expires_in":{expires}}}"#))
                    }
                }
                ("POST", p) if p.ends_with("/token") => {
                    if body.contains("grant_type=refresh_token") {
                        if body.contains("refresh_token=R-ok") {
                            json(r#"{"access_token":"A2"}"#)
                        } else if body.contains("refresh_token=R-bad") {
                            err(400, "invalid_grant", "AADSTS70008: expired")
                        } else {
                            err(500, "server_error", "Try later\nCorrelation id: y")
                        }
                    } else if p.starts_with("/deny/") {
                        err(400, "access_denied", "User declined")
                    } else if p.starts_with("/slow/") {
                        err(400, "authorization_pending", "")
                    } else {
                        match polls.fetch_add(1, Ordering::SeqCst) {
                            0 => err(400, "authorization_pending", ""),
                            1 => err(400, "slow_down", ""),
                            _ => json(r#"{"access_token":"A1","refresh_token":"R1","expires_in":3600}"#),
                        }
                    }
                }
                ("GET", p) if p.starts_with("/me?") => json(r#"{"mail":null,"userPrincipalName":"me@example.com"}"#),
                ("GET", "/me/todo/lists") => {
                    if no_default_list.load(Ordering::SeqCst) {
                        json(r#"{"value":[{"id":"L2","displayName":"Work"}]}"#)
                    } else {
                        json(r#"{"value":[{"id":"L1","displayName":"Tasks","wellknownListName":"defaultList"},{"id":"L2","displayName":"Work"},{"id":"L3","displayName":"Endless"}]}"#)
                    }
                }
                ("GET", "/me/todo/lists/L1/tasks?$top=100") => json(&format!(
                    r#"{{"value":[
                        {{"id":"t1","title":"Book flights","status":"notStarted","importance":"high","dueDateTime":{{"dateTime":"2026-12-04T00:00:00.0000000","timeZone":"UTC"}}}},
                        {{"id":"t2","title":"Done today","status":"completed","completedDateTime":{{"dateTime":"{today}T08:00:00.0000000"}}}},
                        {{"id":"t3","title":"Done long ago","status":"completed","completedDateTime":{{"dateTime":"2020-01-01T08:00:00.0000000"}}}}],
                      "@odata.nextLink":"{me}/page2"}}"#
                )),
                ("GET", "/page2") => json(r#"{"value":[{"id":"t4","title":"Second page","status":"notStarted"}]}"#),
                ("GET", "/me/todo/lists/L2/tasks?$top=100") => json(r#"{"value":[]}"#),
                ("GET", "/me/todo/lists/L3/tasks?$top=100") | ("GET", "/loop") => json(&format!(r#"{{"value":[],"@odata.nextLink":"{me}/loop"}}"#)),
                ("PATCH", "/me/todo/lists/L1/tasks/t1") => json("{}"),
                ("POST", "/me/todo/lists/L1/tasks") => (201, r#"{"id":"new"}"#.into()),
                _ => (404, r#"{"error":{"code":"NotFound"}}"#.into()),
            }
        })
    }

    fn ep(srv: &Server) -> Endpoints {
        Endpoints { login: srv.base.clone(), graph: srv.base.clone() }
    }

    fn new_state() -> Arc<Mutex<TodoState>> {
        Arc::new(Mutex::new(TodoState { status: Status::SignedOut, account: String::new(), tasks: Vec::new(), default_list: None, loading: false, updated: None, notice: None }))
    }

    fn worker(srv: &Server, tenant: &str) -> Worker {
        Worker { state: new_state(), ctx: egui::Context::default(), client_id: "client-1".into(), tenant: tenant.into(), tokens: None, ep: ep(srv), deferred: Default::default() }
    }

    fn signed_in(w: &mut Worker, access: &str) {
        w.tokens = Some(Tokens { access: access.into(), expires: Instant::now() + Duration::from_secs(600), refresh: "R-ok".into() });
    }

    fn count(srv: &Server, prefix: &str) -> usize {
        srv.paths().iter().filter(|p| p.starts_with(prefix)).count()
    }

    /// The fake Microsoft server, and the switch that hides the default list.
    fn graph_server() -> (Server, Arc<AtomicBool>) {
        let flag = Arc::new(AtomicBool::new(false));
        let me = Arc::new(std::sync::OnceLock::new());
        let srv = microsoft(flag.clone(), me.clone());
        let _ = me.set(srv.base.clone());
        (srv, flag)
    }

    #[test]
    fn registration_lives_in_the_keychain() {
        let _g = fake::serial();
        fake::reset();
        assert_eq!(saved_config(), (String::new(), "common".into()));
        assert!(save_config("  client-1 ", " contoso "));
        assert_eq!(saved_config(), ("client-1".into(), "contoso".into()));
        assert!(save_config("", "contoso"), "an empty id removes the registration");
        assert_eq!(saved_config(), (String::new(), "common".into()));
        fake::state().keychain_ok = false;
        assert!(!save_config("x", "y"));
        fake::reset();
        let s = sample();
        assert_eq!(s.len(), 5);
        assert!(s.iter().filter(|t| t.done).count() == 1 && s.iter().any(|t| t.due.is_none()));
    }

    #[test]
    fn lists_tasks_across_pages() {
        let _g = fake::serial();
        fake::reset();
        let (srv, _) = graph_server();
        let mut w = worker(&srv, "common");
        signed_in(&mut w, "A1");
        w.refresh();
        let s = w.state.lock().unwrap();
        assert_eq!(s.status, Status::SignedIn);
        assert_eq!(s.account, "me@example.com");
        assert_eq!(s.default_list.as_deref(), Some("L1"));
        assert!(!s.loading && s.updated.is_some());
        let ids: Vec<&str> = s.tasks.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["t1", "t2", "t4"], "completed long ago is left out; the second page is read");
        let t1 = &s.tasks[0];
        assert!(t1.important && !t1.done && t1.list_name == "Tasks");
        assert_eq!(t1.due.as_deref(), Some("2026-12-04"));
        assert!(s.tasks[1].done && s.tasks[2].due.is_none());
        assert_eq!(count(&srv, "GET /loop"), 4, "at most five pages per list");
        drop(s);
        assert!(srv.requests().iter().all(|r| r.2 == "Bearer A1"));
        fake::reset();
    }

    #[test]
    fn refresh_problems() {
        let _g = fake::serial();
        fake::reset();
        let (srv, _) = graph_server();
        // Not signed in at all.
        let mut w = worker(&srv, "common");
        w.state.lock().unwrap().status = Status::SignedIn;
        w.refresh();
        assert_eq!(w.state.lock().unwrap().status, Status::Error("Not signed in".into()));
        // Signed out meanwhile: the error doesn't replace "signed out".
        w.state.lock().unwrap().status = Status::SignedOut;
        w.refresh();
        assert_eq!(w.state.lock().unwrap().status, Status::SignedOut);
        // Graph refuses the call.
        w.ep.graph = format!("{}/nowhere", srv.base);
        signed_in(&mut w, "A1");
        w.state.lock().unwrap().status = Status::SignedIn;
        w.refresh();
        assert!(matches!(&w.state.lock().unwrap().status, Status::Error(e) if e.contains("404")));
        assert!(w.send("PATCH", "/x", serde_json::json!({})).unwrap_err().contains("404"));
        fake::reset();
    }

    #[test]
    fn tokens_and_refreshing_them() {
        let _g = fake::serial();
        fake::reset();
        let (srv, _) = graph_server();
        let mut w = worker(&srv, "common");
        assert_eq!(w.access(), None, "no tokens and nothing in the Keychain");
        // Expired: refreshed with the token kept in memory.
        w.tokens = Some(Tokens { access: "old".into(), expires: Instant::now() - Duration::from_secs(1), refresh: "R-ok".into() });
        assert_eq!(w.access().as_deref(), Some("A2"));
        assert_eq!(w.access().as_deref(), Some("A2"), "still valid: no new request");
        assert_eq!(count(&srv, "POST /common/oauth2/v2.0/token"), 1);
        assert_eq!(w.tokens.as_ref().unwrap().refresh, "R-ok", "the old refresh token is kept when none comes back");
        // From the Keychain at start-up.
        w.tokens = None;
        crate::mac::keychain_set(KC_REFRESH, "R-ok");
        assert_eq!(w.access().as_deref(), Some("A2"));
        // No new refresh token in the answer: the Keychain's one is kept for the next refresh.
        assert_eq!(w.tokens.as_ref().unwrap().refresh, "R-ok");
        // Revoked: signed out and forgotten.
        w.tokens = None;
        crate::mac::keychain_set(KC_REFRESH, "R-bad");
        assert_eq!(w.access(), None);
        assert_eq!(w.state.lock().unwrap().status, Status::SignedOut);
        assert_eq!(crate::mac::keychain_get(KC_REFRESH), None);
        // Another failure: the first line of Microsoft's description is shown.
        crate::mac::keychain_set(KC_REFRESH, "R-err");
        assert_eq!(w.access(), None);
        assert_eq!(w.state.lock().unwrap().status, Status::Error("Try later".into()));
        assert_eq!(crate::mac::keychain_get(KC_REFRESH).as_deref(), Some("R-err"), "kept: it may work later");
        // An answer without a lifetime counts as one hour; a new refresh token is stored.
        w.store_tokens(&serde_json::json!({"access_token":"A9","refresh_token":"R9"}), "");
        assert!(w.tokens.as_ref().unwrap().expires > Instant::now() + Duration::from_secs(3000));
        assert_eq!(crate::mac::keychain_get(KC_REFRESH).as_deref(), Some("R9"));
        // Nothing listening.
        let mut off = worker(&srv, "common");
        off.ep.login = "http://127.0.0.1:1".into();
        assert!(!off.refresh_with("R-ok"));
        assert!(matches!(&off.state.lock().unwrap().status, Status::Error(_)));
        fake::reset();
    }

    #[test]
    fn device_code_sign_in() {
        let _g = fake::serial();
        fake::reset();
        let (srv, _) = graph_server();
        let (_tx, rx) = channel::<Cmd>();
        // Waits (pending, then slow down), then signs in and loads the tasks.
        let mut w = worker(&srv, "common");
        w.sign_in(&rx);
        assert_eq!(w.state.lock().unwrap().status, Status::SignedIn);
        assert!(fake::called("open_url https://microsoft.com/devicelogin"));
        assert_eq!(crate::mac::keychain_get(KC_REFRESH).as_deref(), Some("R1"));
        assert_eq!(w.state.lock().unwrap().tasks.len(), 3);
        assert_eq!(count(&srv, "POST /common/oauth2/v2.0/token"), 3);
        // Refused, unknown app, code expired.
        let mut w = worker(&srv, "deny");
        w.sign_in(&rx);
        assert_eq!(w.state.lock().unwrap().status, Status::Error("User declined".into()));
        let mut w = worker(&srv, "bad");
        w.sign_in(&rx);
        assert_eq!(w.state.lock().unwrap().status, Status::Error("AADSTS700016: App not found.".into()));
        let mut w = worker(&srv, "slow");
        w.sign_in(&rx);
        assert_eq!(w.state.lock().unwrap().status, Status::Error("The sign-in code expired. Try again.".into()));
        fake::reset();
    }

    #[test]
    fn commands_during_sign_in() {
        let _g = fake::serial();
        fake::reset();
        let (srv, _) = graph_server();
        let (tx, rx) = channel::<Cmd>();
        let mut w = worker(&srv, "slow");
        tx.send(Cmd::SignOut).unwrap();
        w.sign_in(&rx);
        assert_eq!(w.state.lock().unwrap().status, Status::SignedOut, "cancelled");
        // Other commands sent while waiting for the code are kept for afterwards
        // (a repeated "Sign in" is dropped).
        tx.send(Cmd::Add { title: "Kept".into() }).unwrap();
        tx.send(Cmd::SignIn).unwrap();
        w.sign_in(&rx);
        assert_eq!(w.deferred.len(), 1);
        assert!(matches!(w.deferred.front(), Some(Cmd::Add { title }) if title == "Kept"));
        fake::reset();
    }

    fn wait(st: &Arc<Mutex<TodoState>>, f: impl Fn(&TodoState) -> bool) -> bool {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(5) {
            if f(&st.lock().unwrap()) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn worker_loop() {
        let _g = fake::serial();
        fake::reset();
        let (shot, _) = start(egui::Context::default(), true, String::new(), String::new());
        let g = shot.lock().unwrap();
        assert_eq!((g.status.clone(), g.tasks.len()), (Status::SignedIn, 5));
        drop(g);
        let (srv, no_default) = graph_server();
        // No registration yet.
        let (st, tx) = start_with(egui::Context::default(), false, " ".into(), String::new(), ep(&srv));
        assert_eq!(st.lock().unwrap().status, Status::NotSetUp);
        fake::take_calls();
        tx.send(Cmd::SignIn).unwrap();
        tx.send(Cmd::SignOut).unwrap();
        // Signing out forgets the refresh token: wait until it has, before storing one below.
        assert!(wait(&st, |_| fake::called("keychain_set msgraph-refresh-token")));
        assert_eq!(st.lock().unwrap().status, Status::NotSetUp);
        drop(tx);

        // Signed in on an earlier run.
        crate::mac::keychain_set(KC_REFRESH, "R-ok");
        let (st, tx) = start_with(egui::Context::default(), false, "client-1".into(), " ".into(), ep(&srv));
        let ok = wait(&st, |s| s.status == Status::SignedIn && s.tasks.len() == 3);
        if !ok {
            let g = st.lock().unwrap();
            panic!("{:?} {} tasks; requests {:?}", g.status, g.tasks.len(), srv.paths());
        }
        // Tick a task, add one.
        tx.send(Cmd::SetDone { list_id: "L1".into(), task_id: "t1".into(), done: true }).unwrap();
        tx.send(Cmd::Add { title: "Buy milk".into() }).unwrap();
        assert!(wait(&st, |_| count(&srv, "POST /me/todo/lists/L1/tasks") == 1));
        let reqs = srv.requests();
        assert!(reqs.iter().any(|r| r.0 == "PATCH" && r.3.contains("completed")));
        assert!(reqs.iter().any(|r| r.0 == "POST" && r.3.contains("Buy milk")));
        assert!(wait(&st, |s| s.notice.is_none()));
        // A tick that fails: a notice survives the refresh, and the list stays.
        tx.send(Cmd::SetDone { list_id: "L1".into(), task_id: "missing".into(), done: false }).unwrap();
        tx.send(Cmd::Refresh).unwrap();
        assert!(wait(&st, |_| count(&srv, "PATCH /me/todo/lists/L1/tasks/missing") == 1));
        assert!(wait(&st, |s| s.status == Status::SignedIn && !s.tasks.is_empty() && s.notice.as_deref().is_some_and(|n| n.starts_with("The task couldn't be updated"))));
        // No list marked as default: new tasks go to the first list.
        no_default.store(true, Ordering::SeqCst);
        tx.send(Cmd::Refresh).unwrap();
        assert!(wait(&st, |s| s.default_list.as_deref() == Some("L2")));
        tx.send(Cmd::Add { title: "Fallback".into() }).unwrap();
        assert!(wait(&st, |_| srv.requests().iter().any(|r| r.0 == "POST" && r.1.starts_with("/me/todo/lists/L2/tasks") && r.3.contains("Fallback"))));
        // Refreshes by themselves every REFRESH_EVERY.
        let before = count(&srv, "GET /me?");
        assert!(wait(&st, |_| count(&srv, "GET /me?") > before));
        no_default.store(false, Ordering::SeqCst);
        // Same registration, other tenant: still signed in. Another app: signed out.
        tx.send(Cmd::Configure { client_id: "client-1".into(), tenant: "".into() }).unwrap();
        tx.send(Cmd::Configure { client_id: "client-2".into(), tenant: "contoso".into() }).unwrap();
        assert!(wait(&st, |s| s.status == Status::SignedOut));
        assert_eq!(crate::mac::keychain_get(KC_REFRESH), None);
        tx.send(Cmd::Refresh).unwrap(); // nothing to refresh with
        tx.send(Cmd::SignOut).unwrap();
        assert!(wait(&st, |s| s.tasks.is_empty() && s.account.is_empty() && s.status == Status::SignedOut));
        tx.send(Cmd::Configure { client_id: "".into(), tenant: "".into() }).unwrap();
        assert!(wait(&st, |s| s.status == Status::NotSetUp));
        tx.send(Cmd::SignOut).unwrap();
        assert!(wait(&st, |s| s.status == Status::NotSetUp));
        drop(tx); // the worker ends
        fake::reset();
    }
}
