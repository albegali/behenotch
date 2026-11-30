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
const GRAPH: &str = "https://graph.microsoft.com/v1.0";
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
pub const REFRESH_EVERY: Duration = Duration::from_secs(120);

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
}

impl Worker {
    fn set_status(&self, s: Status) {
        self.state.lock().unwrap().status = s;
        self.ctx.request_repaint();
    }

    fn token_url(&self) -> String {
        format!("https://login.microsoftonline.com/{}/oauth2/v2.0/token", self.tenant)
    }

    fn refresh_with(&mut self, refresh: &str) -> bool {
        let r = form(
            &self.token_url(),
            &[("client_id", &self.client_id), ("grant_type", "refresh_token"), ("refresh_token", refresh), ("scope", SCOPE)],
        );
        match r {
            Ok(v) => {
                self.store_tokens(&v);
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

    fn store_tokens(&mut self, v: &Value) {
        let access = v["access_token"].as_str().unwrap_or("").to_string();
        let refresh = v["refresh_token"].as_str().map(|s| s.to_string()).or_else(|| self.tokens.as_ref().map(|t| t.refresh.clone())).unwrap_or_default();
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
        let url = if path.starts_with("http") { path.to_string() } else { format!("{GRAPH}{path}") };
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
        ureq::request(method, &format!("{GRAPH}{path}"))
            .timeout(Duration::from_secs(20))
            .set("Authorization", &format!("Bearer {tok}"))
            .send_json(body)
            .map_err(|e| e.to_string())?
            .into_json::<Value>()
            .map_err(|e| e.to_string())
    }

    fn sign_in(&mut self, rx: &Receiver<Cmd>) {
        let url = format!("https://login.microsoftonline.com/{}/oauth2/v2.0/devicecode", self.tenant);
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
        let deadline = Instant::now() + Duration::from_secs(v["expires_in"].as_u64().unwrap_or(900));
        self.set_status(Status::SigningIn { code, url: verify.clone() });
        mac::open_url(&verify);
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_secs(interval));
            if let Ok(Cmd::SignOut) = rx.try_recv() {
                self.set_status(Status::SignedOut);
                return;
            }
            match form(
                &self.token_url(),
                &[("client_id", &self.client_id), ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"), ("device_code", &device)],
            ) {
                Ok(tok) => {
                    self.store_tokens(&tok);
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
            let today = chrono::Local::now().format("%Y-%m-%d").to_string();
            for l in lists["value"].as_array().cloned().unwrap_or_default() {
                let lid = l["id"].as_str().unwrap_or("").to_string();
                let lname = l["displayName"].as_str().unwrap_or("").to_string();
                if l["wellknownListName"].as_str() == Some("defaultList") {
                    default_list = Some(lid.clone());
                }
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
            Ok((account, tasks, default_list))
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
    let (tx, rx) = channel::<Cmd>();
    let state = Arc::new(Mutex::new(TodoState {
        status: if screenshot { Status::SignedIn } else if client_id.trim().is_empty() { Status::NotSetUp } else { Status::SignedOut },
        account: if screenshot { "you@example.com".into() } else { String::new() },
        tasks: if screenshot { sample() } else { Vec::new() },
        default_list: None,
        loading: false,
        updated: None,
    }));
    if screenshot {
        return (state, tx);
    }
    let st = state.clone();
    std::thread::spawn(move || {
        let mut w = Worker { state: st, ctx, client_id: client_id.trim().to_string(), tenant: if tenant.trim().is_empty() { "common".into() } else { tenant.trim().to_string() }, tokens: None };
        // Already signed in on an earlier run?
        if !w.client_id.is_empty() && mac::keychain_get(KC_REFRESH).is_some() {
            w.refresh();
        }
        loop {
            let cmd = match rx.recv_timeout(REFRESH_EVERY) {
                Ok(c) => Some(c),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                Err(_) => return,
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
                    s.status = if w.client_id.is_empty() { Status::NotSetUp } else { Status::SignedOut };
                    drop(s);
                    w.ctx.request_repaint();
                }
                Some(Cmd::SetDone { list_id, task_id, done }) => {
                    let body = serde_json::json!({ "status": if done { "completed" } else { "notStarted" } });
                    if let Err(e) = w.send("PATCH", &format!("/me/todo/lists/{list_id}/tasks/{task_id}"), body) {
                        w.state.lock().unwrap().status = Status::Error(e);
                    }
                    w.refresh();
                }
                Some(Cmd::Add { title }) => {
                    let list = w.state.lock().unwrap().default_list.clone();
                    if let Some(l) = list {
                        if let Err(e) = w.send("POST", &format!("/me/todo/lists/{l}/tasks"), serde_json::json!({ "title": title })) {
                            w.state.lock().unwrap().status = Status::Error(e);
                        }
                        w.refresh();
                    }
                }
            }
        }
    });
    (state, tx)
}
