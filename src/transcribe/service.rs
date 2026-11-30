//! The transcription session: state machine, audio pacing, reconnection, rollover,
//! silence auto-stop and usage accounting. Runs on its own thread; the UI reads `Shared`.

use super::audio::{self, AudioInput, MacAudio};
use super::client::{self, ClientError, StreamClient};
use super::config;
use super::model::Transcript;
use super::protocol::{explain, ServerMsg};
use super::store::{self, TranscriptStore};
use super::usage::{month_key, UsageTracker};
use super::log;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Idle,
    Connecting,
    Live,
    Reconnecting,
    Stopping,
    Error(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Trigger {
    Manual,
    /// Started for a detected meeting (key, app name).
    Meeting(String, String),
}

#[derive(Clone)]
pub struct StartConfig {
    pub api_key: String,
    /// 0 microphone + system, 1 microphone only, 2 system only.
    pub mode: u8,
    pub silence_minutes: u32,
    pub keep_audio: bool,
    pub data_dir: PathBuf,
    pub event: Option<String>,
    pub trigger: Trigger,
    /// Also copy the transcript here every 10 s and at the end.
    pub export_dir: Option<PathBuf>,
}

/// How often the transcript is copied to the export folder while live.
pub const EXPORT_EVERY: Duration = Duration::from_secs(10);

pub enum Cmd {
    Start(StartConfig),
    Stop,
    /// Cancel the silence countdown.
    KeepGoing,
    Rename { label: String, name: String },
    ClearView,
    Test { api_key: String },
}

pub struct Shared {
    pub status: Status,
    /// Non-fatal notes (e.g. "microphone only").
    pub notice: Option<String>,
    pub started: Option<Instant>,
    pub transcript: Transcript,
    /// When the silence countdown ends.
    pub countdown: Option<Instant>,
    pub files: Option<(PathBuf, PathBuf)>,
    pub trigger: Option<Trigger>,
    pub test_result: Option<Result<String, String>>,
    pub testing: bool,
}

impl Shared {
    pub fn active(&self) -> bool {
        matches!(self.status, Status::Connecting | Status::Live | Status::Reconnecting | Status::Stopping)
    }
}

pub struct Service {
    pub shared: Arc<Mutex<Shared>>,
    pub usage: Arc<Mutex<UsageTracker>>,
    tx: Sender<Cmd>,
}

impl Service {
    pub fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
    }
}

struct Conn {
    client: Box<dyn StreamClient>,
    id: u32,
    offset_ms: i64,
    opened: Instant,
    began: bool,
    terminating: Option<Instant>,
    done: bool,
    server_secs: Option<f64>,
}

type Connector = Box<dyn Fn(&str) -> Result<Box<dyn StreamClient>, ClientError> + Send + Sync>;

struct Session {
    cfg: StartConfig,
    audio: Box<dyn AudioInput>,
    store: TranscriptStore,
    conns: Vec<Conn>,
    next_id: u32,
    pending: Option<(Receiver<Result<Box<dyn StreamClient>, ClientError>>, bool)>,
    retry_at: Option<Instant>,
    backoff: u64,
    buffer: VecDeque<Vec<u8>>,
    dropped_secs: f64,
    sent_ms: i64,
    next_chunk: Instant,
    credit: f64,
    last_tick: Instant,
    last_speech: Instant,
    stopping: Option<Instant>,
    started: Instant,
    last_export: Instant,
    export_failed: bool,
}

fn export(s: &mut Session, shared: &Arc<Mutex<Shared>>) {
    let Some(dir) = s.cfg.export_dir.clone() else { return };
    s.last_export = Instant::now();
    match s.store.export_to(&dir) {
        Ok(()) => {
            if s.export_failed {
                s.export_failed = false;
                shared.lock().unwrap().notice = None;
            }
        }
        Err(e) => {
            if !s.export_failed {
                log(&format!("export failed: {}", e.kind()));
                shared.lock().unwrap().notice = Some(format!("Couldn't copy the transcript to {} ({}).", dir.display(), e.kind()));
            }
            s.export_failed = true;
        }
    }
}

fn real_connector() -> Connector {
    Box::new(|key: &str| client::connect(key).map(|c| Box::new(c) as Box<dyn StreamClient>))
}

pub fn start(ctx: egui::Context, data_dir: PathBuf) -> Service {
    let (tx, rx) = channel::<Cmd>();
    let shared = Arc::new(Mutex::new(Shared {
        status: Status::Idle,
        notice: None,
        started: None,
        transcript: Transcript::default(),
        countdown: None,
        files: None,
        trigger: None,
        test_result: None,
        testing: false,
    }));
    let usage = Arc::new(Mutex::new(UsageTracker::load(&data_dir)));
    let (sh, us) = (shared.clone(), usage.clone());
    let connector: Arc<Connector> = Arc::new(real_connector());
    std::thread::Builder::new()
        .name("transcription".into())
        .spawn(move || run(rx, sh, us, ctx, connector))
        .ok();
    Service { shared, usage, tx }
}

fn repaint(ctx: &egui::Context, last: &mut Instant) {
    // At most ~10 updates a second.
    if last.elapsed() >= Duration::from_millis(100) {
        ctx.request_repaint();
        *last = Instant::now();
    } else {
        ctx.request_repaint_after(Duration::from_millis(100));
    }
}

fn run(rx: Receiver<Cmd>, shared: Arc<Mutex<Shared>>, usage: Arc<Mutex<UsageTracker>>, ctx: egui::Context, connector: Arc<Connector>) {
    let mut session: Option<Session> = None;
    let mut last_paint = Instant::now();
    loop {
        // Commands
        let cmd = if session.is_some() {
            match rx.try_recv() {
                Ok(c) => Some(c),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => return,
            }
        } else {
            match rx.recv_timeout(Duration::from_millis(250)) {
                Ok(c) => Some(c),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                Err(_) => return,
            }
        };
        if let Some(c) = cmd {
            match c {
                Cmd::Start(cfg) => {
                    if session.is_none() {
                        session = begin(cfg, &shared, &connector);
                        ctx.request_repaint();
                    }
                }
                Cmd::Stop => {
                    if let Some(s) = &mut session {
                        if s.stopping.is_none() {
                            stop(s, &shared);
                        }
                    }
                }
                Cmd::KeepGoing => {
                    if let Some(s) = &mut session {
                        s.last_speech = Instant::now();
                    }
                    shared.lock().unwrap().countdown = None;
                }
                Cmd::Rename { label, name } => {
                    shared.lock().unwrap().transcript.rename(&label, &name);
                    if let Some(s) = &mut session {
                        s.store.rename(&label, &name);
                    }
                    ctx.request_repaint();
                }
                Cmd::ClearView => {
                    shared.lock().unwrap().transcript.clear_view();
                    ctx.request_repaint();
                }
                Cmd::Test { api_key } => test_connection(api_key, shared.clone(), usage.clone(), ctx.clone(), connector.clone()),
            }
        }
        if let Some(s) = &mut session {
            let changed = tick(s, &shared, &usage, &connector);
            let finished = s.stopping.is_some() && s.conns.iter().all(|c| c.done) && s.pending.is_none();
            if finished || s.stopping.map(|t| t.elapsed() > Duration::from_secs(config::STOP_TIMEOUT_SECS + 1)).unwrap_or(false) {
                finish(s, &shared, &usage);
                session = None;
                ctx.request_repaint();
            } else if changed {
                repaint(&ctx, &mut last_paint);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn begin(cfg: StartConfig, shared: &Arc<Mutex<Shared>>, connector: &Arc<Connector>) -> Option<Session> {
    let dir = store::folder(&cfg.data_dir);
    let store = match TranscriptStore::create(&dir, cfg.event.clone(), cfg.keep_audio) {
        Ok(s) => s,
        Err(e) => {
            shared.lock().unwrap().status = Status::Error(format!("Couldn't create the transcript file ({e})."));
            return None;
        }
    };
    let mut audio: Box<dyn AudioInput> = Box::new(MacAudio);
    let notice = match audio.start(cfg.mode) {
        Ok(n) => n,
        Err(e) => {
            shared.lock().unwrap().status = Status::Error(e);
            return None;
        }
    };
    log(&format!("session starting, files {}", store.md.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()));
    {
        let mut sh = shared.lock().unwrap();
        sh.status = Status::Connecting;
        sh.notice = if notice.is_empty() { None } else { Some(notice) };
        sh.started = Some(Instant::now());
        sh.transcript = Transcript::default();
        sh.countdown = None;
        sh.files = Some((store.md.clone(), store.json.clone()));
        sh.trigger = Some(cfg.trigger.clone());
    }
    let now = Instant::now();
    let mut s = Session {
        cfg,
        audio,
        store,
        conns: Vec::new(),
        next_id: 0,
        pending: None,
        retry_at: None,
        backoff: 1,
        buffer: VecDeque::new(),
        dropped_secs: 0.0,
        sent_ms: 0,
        next_chunk: now + Duration::from_millis(config::CHUNK_MS as u64),
        credit: 0.0,
        last_tick: now,
        last_speech: now,
        stopping: None,
        started: now,
        last_export: now,
        export_failed: false,
    };
    export(&mut s, shared);
    open_connection(&mut s, connector, false);
    Some(s)
}

fn open_connection(s: &mut Session, connector: &Arc<Connector>, rollover: bool) {
    let (tx, rx) = channel();
    let key = s.cfg.api_key.clone();
    let c = connector.clone();
    std::thread::spawn(move || {
        let _ = tx.send(c(&key));
    });
    s.pending = Some((rx, rollover));
}

fn active(s: &mut Session) -> Option<&mut Conn> {
    s.conns.iter_mut().rev().find(|c| c.terminating.is_none() && !c.done)
}

fn fatal(s: &mut Session, shared: &Arc<Mutex<Shared>>, msg: String) {
    log("session stopped by an error");
    stop(s, shared);
    shared.lock().unwrap().status = Status::Error(msg);
}

fn lost_connection(s: &mut Session, shared: &Arc<Mutex<Shared>>, id: u32, retry_in: u64) {
    if let Some(c) = s.conns.iter_mut().find(|c| c.id == id) {
        c.done = true;
    }
    if s.stopping.is_some() {
        return;
    }
    if active(s).is_none() && s.pending.is_none() && s.retry_at.is_none() {
        let wait = retry_in.max(s.backoff);
        s.retry_at = Some(Instant::now() + Duration::from_secs(wait));
        s.backoff = (s.backoff * 2).min(30);
        shared.lock().unwrap().status = Status::Reconnecting;
        log(&format!("connection lost, retrying in {wait} s"));
    }
}

/// One pass of the session loop. Returns true when the view changed.
fn tick(s: &mut Session, shared: &Arc<Mutex<Shared>>, usage: &Arc<Mutex<UsageTracker>>, connector: &Arc<Connector>) -> bool {
    let now = Instant::now();
    let mut changed = false;

    // 1. Cut audio into 50 ms chunks at real-time pace (not while stopping).
    if s.stopping.is_none() {
        if now.duration_since(s.next_chunk) > Duration::from_secs(2) {
            s.next_chunk = now;
        }
        while now >= s.next_chunk {
            let chunk = audio::next_chunk(s.audio.as_mut());
            s.store.write_audio(&chunk);
            s.buffer.push_back(chunk);
            s.next_chunk += Duration::from_millis(config::CHUNK_MS as u64);
        }
        let max = config::RECONNECT_BUFFER_SECS * 1000 / config::CHUNK_MS as usize;
        while s.buffer.len() > max {
            s.buffer.pop_front();
            s.dropped_secs += config::CHUNK_MS as f64 / 1000.0;
        }
    }

    // 2. Send at real-time pace; a backlog after reconnecting drains at 1.5× speed.
    let dt = now.duration_since(s.last_tick).as_secs_f64() * 1000.0;
    s.last_tick = now;
    s.credit = (s.credit + dt * 1.5 / config::CHUNK_MS as f64).min(4.0);
    if let Some(i) = s.conns.iter().rposition(|c| c.terminating.is_none() && !c.done) {
        if s.dropped_secs > 0.0 {
            let lost = s.dropped_secs;
            s.dropped_secs = 0.0;
            s.sent_ms += (lost * 1000.0) as i64;
            shared.lock().unwrap().transcript.add_gap(s.sent_ms, lost);
            s.store.add_gap(s.sent_ms, lost);
            changed = true;
        }
        while s.credit >= 1.0 {
            let Some(chunk) = s.buffer.pop_front() else { break };
            s.credit -= 1.0;
            if let Err(e) = s.conns[i].client.send_audio(&chunk) {
                s.buffer.push_front(chunk);
                let id = s.conns[i].id;
                log(&format!("send failed: {:?}", std::mem::discriminant(&e)));
                lost_connection(s, shared, id, 1);
                break;
            }
            s.sent_ms += config::CHUNK_MS as i64;
        }
    }

    // 3. Messages from every open connection.
    let ids: Vec<u32> = s.conns.iter().filter(|c| !c.done).map(|c| c.id).collect();
    for id in ids {
        let Some(idx) = s.conns.iter().position(|c| c.id == id) else { continue };
        let polled = s.conns[idx].client.poll();
        match polled {
            Ok(msgs) => {
                for m in msgs {
                    match m {
                        ServerMsg::Begin { id: sid, configuration, .. } => {
                            log(&format!("session began: {sid}"));
                            let model = configuration.as_ref().and_then(|c| c["model"].as_str()).map(|m| m.to_string());
                            if let Some(m) = model.filter(|m| m != config::MODEL) {
                                shared.lock().unwrap().notice = Some(format!("AssemblyAI used the model \"{m}\" instead of \"{}\".", config::MODEL));
                            }
                            s.store.add_session_id(&sid);
                            s.conns[idx].began = true;
                            s.backoff = 1;
                            let mut sh = shared.lock().unwrap();
                            if matches!(sh.status, Status::Connecting | Status::Reconnecting) {
                                sh.status = Status::Live;
                            }
                            changed = true;
                        }
                        ServerMsg::Turn(t) => {
                            let offset = s.conns[idx].offset_ms;
                            let has_text = !t.live_text().trim().is_empty();
                            let fin = shared.lock().unwrap().transcript.apply(id, offset, &t);
                            if let Some(f) = fin {
                                if let Err(e) = s.store.append_turn(f) {
                                    log(&format!("transcript write failed: {}", e.kind()));
                                }
                            }
                            if has_text {
                                s.last_speech = now;
                                shared.lock().unwrap().countdown = None;
                            }
                            changed = true;
                        }
                        ServerMsg::Termination { session_duration_seconds, audio_duration_seconds } => {
                            log(&format!("session terminated: {session_duration_seconds:.0} s session, {audio_duration_seconds:.0} s audio"));
                            s.conns[idx].server_secs = Some(session_duration_seconds);
                            s.conns[idx].done = true;
                        }
                        ServerMsg::Error { error_code, error } => {
                            if error_code == 1000 || s.conns[idx].terminating.is_some() {
                                s.conns[idx].done = true;
                                continue;
                            }
                            log(&format!("server error code {error_code}"));
                            let p = explain(error_code, &error);
                            if p.auth || !p.retry {
                                fatal(s, shared, p.message);
                                return true;
                            }
                            let wait = if error.to_lowercase().contains("too many") { 30 } else { 1 };
                            lost_connection(s, shared, id, wait);
                            changed = true;
                        }
                        ServerMsg::Other => {}
                    }
                }
            }
            Err(ClientError::Closed { code, reason }) => {
                if s.conns[idx].terminating.is_some() || code == 1000 {
                    s.conns[idx].done = true;
                } else {
                    log(&format!("connection closed with code {code}"));
                    let p = explain(code, &reason);
                    if p.auth {
                        fatal(s, shared, p.message);
                        return true;
                    }
                    lost_connection(s, shared, id, 1);
                }
                changed = true;
            }
            Err(_) => {
                if s.conns[idx].terminating.is_some() {
                    s.conns[idx].done = true;
                } else {
                    lost_connection(s, shared, id, 1);
                }
                changed = true;
            }
        }
    }

    // 4. Close finished connections and count their time.
    for c in s.conns.iter_mut() {
        if !c.done {
            if let Some(t) = c.terminating {
                if t.elapsed() > Duration::from_secs(config::STOP_TIMEOUT_SECS) {
                    c.done = true;
                }
            }
        }
    }
    let month = month_key(chrono::Local::now());
    s.conns.retain_mut(|c| {
        if c.done {
            c.client.close();
            let secs = c.server_secs.unwrap_or_else(|| c.opened.elapsed().as_secs_f64());
            usage.lock().unwrap().add(&month, secs);
            false
        } else {
            true
        }
    });

    // 5. A connection being opened (first, reconnect or rollover).
    if let Some((rx, rollover)) = &s.pending {
        let rollover = *rollover;
        match rx.try_recv() {
            Ok(Ok(client)) => {
                s.pending = None;
                s.retry_at = None;
                let id = s.next_id;
                s.next_id += 1;
                // Rollover: the old connection finishes its turn and terminates.
                if rollover {
                    for c in s.conns.iter_mut().filter(|c| c.terminating.is_none()) {
                        let _ = c.client.send_terminate();
                        c.terminating = Some(now);
                    }
                }
                s.conns.push(Conn { client, id, offset_ms: s.sent_ms, opened: now, began: false, terminating: None, done: false, server_secs: None });
                if s.stopping.is_some() {
                    let c = s.conns.last_mut().unwrap();
                    let _ = c.client.send_terminate();
                    c.terminating = Some(now);
                }
                changed = true;
            }
            Ok(Err(ClientError::Auth(m))) => {
                s.pending = None;
                fatal(s, shared, m);
                return true;
            }
            Ok(Err(e)) => {
                s.pending = None;
                let msg = match e {
                    ClientError::Network(m) => m,
                    ClientError::Closed { reason, .. } => reason,
                    ClientError::Auth(m) => m,
                };
                if s.stopping.is_none() {
                    let wait = s.backoff;
                    s.retry_at = Some(now + Duration::from_secs(wait));
                    s.backoff = (s.backoff * 2).min(30);
                    let mut sh = shared.lock().unwrap();
                    sh.status = Status::Reconnecting;
                    sh.notice = Some(msg);
                    changed = true;
                }
            }
            Err(_) => {}
        }
    } else if let Some(t) = s.retry_at {
        if now >= t && s.stopping.is_none() {
            s.retry_at = None;
            open_connection(s, connector, false);
        }
    } else if s.stopping.is_none() {
        // 6. Roll over before the provider's 3-hour limit, without losing audio.
        let age = active(s).map(|c| c.opened.elapsed().as_secs());
        if age.map(|a| a >= config::ROLLOVER_AFTER_SECS).unwrap_or(false) {
            log("rolling over to a new connection");
            open_connection(s, connector, true);
        }
    }

    // 7. Copy the transcript to the export folder every 10 s.
    if s.cfg.export_dir.is_some() && now.duration_since(s.last_export) >= EXPORT_EVERY {
        export(s, shared);
    }

    // 8. Silence: count down 30 s after N minutes without speech, then stop.
    if s.stopping.is_none() && s.cfg.silence_minutes > 0 {
        let quiet = now.duration_since(s.last_speech);
        let limit = Duration::from_secs(s.cfg.silence_minutes as u64 * 60);
        let mut sh = shared.lock().unwrap();
        if quiet >= limit {
            match sh.countdown {
                None => {
                    sh.countdown = Some(now + Duration::from_secs(config::COUNTDOWN_SECS));
                    changed = true;
                }
                Some(t) if now >= t => {
                    drop(sh);
                    log("stopping after silence");
                    stop(s, shared);
                    return true;
                }
                _ => {}
            }
        }
    }
    changed
}

fn stop(s: &mut Session, shared: &Arc<Mutex<Shared>>) {
    if s.stopping.is_some() {
        return;
    }
    s.audio.stop();
    let now = Instant::now();
    s.stopping = Some(now);
    // What's already recorded still goes out before Terminate.
    if let Some(i) = s.conns.iter().rposition(|c| c.terminating.is_none() && !c.done) {
        while let Some(chunk) = s.buffer.pop_front() {
            if s.conns[i].client.send_audio(&chunk).is_err() {
                break;
            }
        }
    }
    s.retry_at = None;
    for c in s.conns.iter_mut().filter(|c| c.terminating.is_none() && !c.done) {
        let _ = c.client.send_terminate();
        c.terminating = Some(now);
    }
    let mut sh = shared.lock().unwrap();
    sh.status = Status::Stopping;
    sh.countdown = None;
}

fn finish(s: &mut Session, shared: &Arc<Mutex<Shared>>, usage: &Arc<Mutex<UsageTracker>>) {
    let month = month_key(chrono::Local::now());
    for c in s.conns.iter_mut() {
        c.client.close();
        let secs = c.server_secs.unwrap_or_else(|| c.opened.elapsed().as_secs_f64());
        usage.lock().unwrap().add(&month, secs);
    }
    s.conns.clear();
    let _ = s.store.finish(s.started.elapsed().as_secs_f64());
    export(s, shared);
    log("session finished");
    let mut sh = shared.lock().unwrap();
    if !matches!(sh.status, Status::Error(_)) {
        sh.status = Status::Idle;
    }
    sh.partial_clear();
    sh.started = None;
    sh.countdown = None;
}

impl Shared {
    fn partial_clear(&mut self) {
        self.transcript.partial = None;
    }
}

/// Open a short EU session and terminate it right away, to check the key and the network.
fn test_connection(api_key: String, shared: Arc<Mutex<Shared>>, usage: Arc<Mutex<UsageTracker>>, ctx: egui::Context, connector: Arc<Connector>) {
    {
        let mut sh = shared.lock().unwrap();
        sh.testing = true;
        sh.test_result = None;
    }
    std::thread::spawn(move || {
        let t0 = Instant::now();
        let result = match connector(&api_key) {
            Err(ClientError::Auth(m)) | Err(ClientError::Network(m)) => Err(m),
            Err(ClientError::Closed { code, reason }) => Err(explain(code, &reason).message),
            Ok(mut c) => {
                let mut ok = None;
                let mut terminated = false;
                let mut server_secs = None;
                while t0.elapsed() < Duration::from_secs(8) {
                    match c.poll() {
                        Ok(msgs) => {
                            for m in msgs {
                                match m {
                                    ServerMsg::Begin { .. } => {
                                        ok = Some(Ok(format!("Connected to {} — the key works.", config::HOST)));
                                        // Half a second of silence, then end the session.
                                        for _ in 0..10 {
                                            let _ = c.send_audio(&vec![0u8; config::CHUNK_SAMPLES * 2]);
                                        }
                                        let _ = c.send_terminate();
                                    }
                                    ServerMsg::Termination { session_duration_seconds, .. } => {
                                        terminated = true;
                                        server_secs = Some(session_duration_seconds);
                                    }
                                    ServerMsg::Error { error_code, error } if error_code != 1000 => {
                                        ok = Some(Err(explain(error_code, &error).message));
                                        terminated = true;
                                    }
                                    _ => {}
                                }
                            }
                        }
                        Err(ClientError::Closed { code, reason }) => {
                            if ok.is_none() {
                                ok = Some(Err(explain(code, &reason).message));
                            }
                            terminated = true;
                        }
                        Err(e) => {
                            if ok.is_none() {
                                ok = Some(Err(format!("{e:?}")));
                            }
                            terminated = true;
                        }
                    }
                    if terminated {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                c.close();
                usage.lock().unwrap().add(&month_key(chrono::Local::now()), server_secs.unwrap_or_else(|| t0.elapsed().as_secs_f64()));
                ok.unwrap_or_else(|| Err("No answer from AssemblyAI within 8 seconds.".into()))
            }
        };
        log(if result.is_ok() { "connection test passed" } else { "connection test failed" });
        let mut sh = shared.lock().unwrap();
        sh.testing = false;
        sh.test_result = Some(result);
        ctx.request_repaint();
    });
}
