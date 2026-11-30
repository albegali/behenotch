//! The transcription session: state machine, audio pacing, reconnection, rollover,
//! silence auto-stop and usage accounting. Runs on its own thread; the UI reads `Shared`.
//!
//! Like Granola, the two sides of a call are kept apart: the microphone ("Me") and the call
//! audio (the other participants, with speaker labels) each get their own AssemblyAI
//! session, as AssemblyAI recommends for multichannel audio. Turns are merged by time; a
//! microphone turn that repeats a call turn (sound from the speakers) is dropped.
//! With "separate" off, both sides are mixed into one session (the earlier behaviour).

use super::audio::{self, AudioInput, MacAudio};
use super::client::{self, ClientError, StreamClient};
use super::config;
use super::log;
use super::model::{Source, Transcript};
use super::protocol::{self, explain, ServerMsg};
use super::store::{self, TranscriptStore};
use super::usage::{month_key, UsageTracker};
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
    /// Transcribe the microphone and the call audio separately (two sessions).
    pub separate: bool,
    /// Microphone to use ("" = the system default).
    pub mic_uid: String,
    /// Echo cancellation / noise suppression on the microphone.
    pub aec: bool,
    pub silence_minutes: u32,
    pub keep_audio: bool,
    pub data_dir: PathBuf,
    pub event: Option<String>,
    pub trigger: Trigger,
    /// Also copy the transcript here every 10 s and at the end.
    pub export_dir: Option<PathBuf>,
    /// $/h for sessions with speaker labels (call audio, or mixed).
    pub rate_labels: f64,
    /// $/h for the microphone session (no speaker labels).
    pub rate_plain: f64,
}

/// How often the transcript is copied to the export folder while live.
pub const EXPORT_EVERY: Duration = Duration::from_secs(10);
/// A source that delivers nothing for this long is restarted (like Granola's dropout restart).
pub const DROPOUT: Duration = Duration::from_millis(3000);

pub enum Cmd {
    Start(StartConfig),
    Stop,
    /// Cancel the silence countdown.
    KeepGoing,
    Rename { label: String, name: String },
    ClearView,
    Test { api_key: String },
    /// Stop sending the microphone (talking to someone in the room, not to the call).
    MuteMic(bool),
    /// Use another microphone / echo setting without stopping.
    SwitchMic { uid: String, aec: bool },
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
    /// Live levels 0..1 for the meters.
    pub mic_level: f32,
    pub sys_level: f32,
    pub mic_muted: bool,
    pub echo_cancelling: bool,
    pub separate: bool,
    /// Which sides are being captured (microphone, call audio).
    pub capturing: (bool, bool),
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
    terminating: Option<Instant>,
    done: bool,
    server_secs: Option<f64>,
}

type Connector = Box<dyn Fn(&str, &str) -> Result<Box<dyn StreamClient>, ClientError> + Send + Sync>;

/// One AssemblyAI stream (microphone, call audio, or both mixed).
struct Stream {
    source: Source,
    conns: Vec<Conn>,
    pending: Option<(Receiver<Result<Box<dyn StreamClient>, ClientError>>, bool)>,
    retry_at: Option<Instant>,
    backoff: u64,
    buffer: VecDeque<Vec<u8>>,
    dropped_secs: f64,
    sent_ms: i64,
    credit: f64,
    began: bool,
    rate: f64,
}

impl Stream {
    fn new(source: Source, rate: f64) -> Self {
        Stream {
            source,
            conns: Vec::new(),
            pending: None,
            retry_at: None,
            backoff: 1,
            buffer: VecDeque::new(),
            dropped_secs: 0.0,
            sent_ms: 0,
            credit: 0.0,
            began: false,
            rate,
        }
    }

    fn labels(&self) -> bool {
        self.source != Source::Mic
    }

    fn active_index(&self) -> Option<usize> {
        self.conns.iter().rposition(|c| c.terminating.is_none() && !c.done)
    }

    fn reconnecting(&self) -> bool {
        self.active_index().is_none() && (self.pending.is_some() || self.retry_at.is_some())
    }
}

struct Session {
    cfg: StartConfig,
    audio: Box<dyn AudioInput>,
    store: TranscriptStore,
    streams: Vec<Stream>,
    next_id: u32,
    next_chunk: Instant,
    last_tick: Instant,
    last_speech: Instant,
    stopping: Option<Instant>,
    started: Instant,
    last_export: Instant,
    export_failed: bool,
    mic_muted: bool,
    last_watchdog: Instant,
    last_restart: [Option<Instant>; 2],
    /// Since when the microphone has delivered nothing but exact zeros (no real mic does that).
    mic_digital_silence: Option<Instant>,
    mic_silence_handled: u8,
    last_level_log: Instant,
}

fn real_connector() -> Connector {
    Box::new(|key: &str, url: &str| client::connect(key, url).map(|c| Box::new(c) as Box<dyn StreamClient>))
}

pub fn start(ctx: egui::Context, data_dir: PathBuf) -> Service {
    super::set_log_dir(&data_dir);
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
        mic_level: 0.0,
        sys_level: 0.0,
        mic_muted: false,
        echo_cancelling: false,
        separate: true,
        capturing: (false, false),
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
                        stop(s, &shared);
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
                Cmd::MuteMic(m) => {
                    if let Some(s) = &mut session {
                        s.mic_muted = m;
                    }
                    shared.lock().unwrap().mic_muted = m;
                    ctx.request_repaint();
                }
                Cmd::SwitchMic { uid, aec } => {
                    if let Some(s) = &mut session {
                        s.cfg.mic_uid = uid.clone();
                        s.cfg.aec = aec;
                        s.audio.restart(0, &uid, aec);
                        log("microphone changed");
                    }
                }
            }
        }
        if let Some(s) = &mut session {
            let changed = tick(s, &shared, &usage, &connector);
            let all_done = s.streams.iter().all(|st| st.conns.iter().all(|c| c.done) && st.pending.is_none());
            if s.stopping.is_some() && (all_done || s.stopping.map(|t| t.elapsed() > Duration::from_secs(config::STOP_TIMEOUT_SECS + 1)).unwrap_or(false)) {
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
    let notice = match audio.start(cfg.mode, &cfg.mic_uid, cfg.aec) {
        Ok(n) => n,
        Err(e) => {
            shared.lock().unwrap().status = Status::Error(e);
            return None;
        }
    };
    let mic = cfg.mode != 2;
    let sys = cfg.mode != 1;
    let streams = if cfg.separate {
        let mut v = Vec::new();
        if mic {
            v.push(Stream::new(Source::Mic, cfg.rate_plain));
        }
        if sys {
            v.push(Stream::new(Source::System, cfg.rate_labels));
        }
        v
    } else {
        vec![Stream::new(Source::Mixed, cfg.rate_labels)]
    };
    log(&format!(
        "session starting: {} stream(s), mode {}, separate {}, echo cancelling {}, microphone {}, audio errors {:#06b}",
        streams.len(),
        cfg.mode,
        cfg.separate,
        audio.echo_cancelling(),
        if cfg.mic_uid.is_empty() { "system default" } else { "chosen" },
        crate::mac::audio_errors()
    ));
    {
        let mut sh = shared.lock().unwrap();
        sh.status = Status::Connecting;
        sh.notice = if notice.is_empty() { None } else { Some(notice) };
        sh.started = Some(Instant::now());
        sh.transcript = Transcript::default();
        sh.countdown = None;
        sh.files = Some((store.md.clone(), store.json.clone()));
        sh.trigger = Some(cfg.trigger.clone());
        sh.mic_muted = false;
        sh.echo_cancelling = audio.echo_cancelling();
        sh.separate = cfg.separate;
        sh.capturing = (mic, sys);
    }
    let now = Instant::now();
    let mut s = Session {
        cfg,
        audio,
        store,
        streams,
        next_id: 0,
        next_chunk: now + Duration::from_millis(config::CHUNK_MS as u64),
        last_tick: now,
        last_speech: now,
        stopping: None,
        started: now,
        last_export: now,
        export_failed: false,
        mic_muted: false,
        last_watchdog: now,
        last_restart: [None, None],
        mic_digital_silence: None,
        mic_silence_handled: 0,
        last_level_log: now,
    };
    for i in 0..s.streams.len() {
        open_connection(&mut s.streams[i], &s.cfg.api_key, connector, false);
    }
    export(&mut s, shared);
    Some(s)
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

fn open_connection(st: &mut Stream, key: &str, connector: &Arc<Connector>, rollover: bool) {
    let (tx, rx) = channel();
    let key = key.to_string();
    let url = protocol::url(st.labels());
    let c = connector.clone();
    std::thread::spawn(move || {
        let _ = tx.send(c(&key, &url));
    });
    st.pending = Some((rx, rollover));
}

fn lost_connection(st: &mut Stream, stopping: bool, id: u32, retry_in: u64) {
    if let Some(c) = st.conns.iter_mut().find(|c| c.id == id) {
        c.done = true;
    }
    if stopping {
        return;
    }
    if st.active_index().is_none() && st.pending.is_none() && st.retry_at.is_none() {
        let wait = retry_in.max(st.backoff);
        st.retry_at = Some(Instant::now() + Duration::from_secs(wait));
        st.backoff = (st.backoff * 2).min(30);
        log(&format!("{} stream lost, retrying in {wait} s", st.source.as_str()));
    }
}

fn update_status(s: &Session, shared: &Arc<Mutex<Shared>>) {
    let mut sh = shared.lock().unwrap();
    if s.stopping.is_some() || matches!(sh.status, Status::Error(_)) {
        return;
    }
    let any_began = s.streams.iter().any(|st| st.began);
    let reconnecting = s.streams.iter().any(|st| st.began && st.reconnecting());
    sh.status = if reconnecting {
        Status::Reconnecting
    } else if any_began {
        Status::Live
    } else if s.streams.iter().any(|st| st.retry_at.is_some()) {
        Status::Reconnecting
    } else {
        Status::Connecting
    };
}

/// One pass of the session loop. Returns true when the view changed.
fn tick(s: &mut Session, shared: &Arc<Mutex<Shared>>, usage: &Arc<Mutex<UsageTracker>>, connector: &Arc<Connector>) -> bool {
    let now = Instant::now();
    let mut changed = false;
    let stopping = s.stopping.is_some();

    // 1. Cut audio into 50 ms chunks at real-time pace, one buffer per stream.
    if !stopping {
        if now.duration_since(s.next_chunk) > Duration::from_secs(2) {
            s.next_chunk = now;
        }
        let (mut ml, mut sl) = (0.0f32, 0.0f32);
        let mut produced = false;
        while now >= s.next_chunk {
            let split = audio::next_split(s.audio.as_mut(), s.mic_muted);
            if !s.mic_muted && s.cfg.mode != 2 {
                if split.mic.iter().all(|x| *x == 0.0) {
                    s.mic_digital_silence.get_or_insert(now);
                } else {
                    s.mic_digital_silence = None;
                }
            }
            ml = ml.max(audio::level(&split.mic));
            sl = sl.max(audio::level(&split.sys));
            let mixed = audio::to_pcm16(&audio::mix(&split.mic, &split.sys, config::CHUNK_SAMPLES));
            s.store.write_audio(&mixed);
            for st in s.streams.iter_mut() {
                let chunk = match st.source {
                    Source::Mic => audio::to_pcm16(&split.mic),
                    Source::System => audio::to_pcm16(&split.sys),
                    Source::Mixed => mixed.clone(),
                };
                st.buffer.push_back(chunk);
            }
            s.next_chunk += Duration::from_millis(config::CHUNK_MS as u64);
            produced = true;
        }
        if produced {
            let mut sh = shared.lock().unwrap();
            sh.mic_level = sh.mic_level * 0.6 + ml * 0.4;
            sh.sys_level = sh.sys_level * 0.6 + sl * 0.4;
        }
        let max = config::RECONNECT_BUFFER_SECS * 1000 / config::CHUNK_MS as usize;
        for st in s.streams.iter_mut() {
            while st.buffer.len() > max {
                st.buffer.pop_front();
                st.dropped_secs += config::CHUNK_MS as f64 / 1000.0;
            }
        }
    }

    // 2. Watchdog: restart a source that stopped delivering audio (device switched, AirPods
    //    moved to headset mode, tap went quiet…).
    if !stopping && now.duration_since(s.last_watchdog) >= Duration::from_secs(1) {
        s.last_watchdog = now;
        for src in [0u8, 1] {
            let stalled = s.audio.age_ms(src).map(|a| a > DROPOUT.as_millis() as f64).unwrap_or(false);
            let recent = s.last_restart[src as usize].map(|t| t.elapsed() < Duration::from_secs(8)).unwrap_or(false);
            if stalled && !recent {
                s.last_restart[src as usize] = Some(now);
                log(if src == 0 { "microphone stalled: restarting" } else { "call audio stalled: restarting" });
                let (uid, aec) = (s.cfg.mic_uid.clone(), s.cfg.aec);
                s.audio.restart(src, &uid, aec);
            }
        }
        // A microphone giving exact digital silence: first retry without echo cancellation
        // (it can render silence with some devices), then tell the person.
        if s.mic_digital_silence.map(|t| t.elapsed() > Duration::from_secs(4)).unwrap_or(false) {
            if s.mic_silence_handled == 0 && s.cfg.aec {
                s.mic_silence_handled = 1;
                s.mic_digital_silence = None;
                s.cfg.aec = false;
                log("microphone silent with echo cancellation: retrying without it");
                let uid = s.cfg.mic_uid.clone();
                s.audio.restart(0, &uid, false);
                shared.lock().unwrap().notice = Some("Echo cancellation gave silence with this microphone, so it's off for this session.".into());
            } else if s.mic_silence_handled < 2 {
                s.mic_silence_handled = 2;
                log("microphone delivers only silence");
                shared.lock().unwrap().notice = Some(
                    "Your microphone is silent. Check that BeheNotch is allowed in Privacy & Security › Microphone, and pick another microphone above.".into(),
                );
            }
        }
        shared.lock().unwrap().echo_cancelling = s.audio.echo_cancelling();
        if now.duration_since(s.last_level_log) >= Duration::from_secs(30) {
            s.last_level_log = now;
            let (ml, sl) = {
                let sh = shared.lock().unwrap();
                (sh.mic_level, sh.sys_level)
            };
            log(&format!(
                "levels: microphone {ml:.2} (last audio {:?} ms ago), call {sl:.2} (last audio {:?} ms ago)",
                s.audio.age_ms(0).map(|v| v as i64),
                s.audio.age_ms(1).map(|v| v as i64)
            ));
        }
    }

    // 3. Each stream: send, read, close, reconnect, roll over.
    let dt = now.duration_since(s.last_tick).as_secs_f64() * 1000.0;
    s.last_tick = now;
    let key = s.cfg.api_key.clone();
    let mut streams = std::mem::take(&mut s.streams);
    let mut fatal_msg: Option<String> = None;
    'streams: for st in streams.iter_mut() {
        let source = st.source;

        // Send at real-time pace; a backlog after reconnecting drains at 1.5× speed.
        st.credit = (st.credit + dt * 1.5 / config::CHUNK_MS as f64).min(4.0);
        if let Some(i) = st.active_index() {
            if st.dropped_secs > 0.0 {
                let lost = st.dropped_secs;
                st.dropped_secs = 0.0;
                st.sent_ms += (lost * 1000.0) as i64;
                shared.lock().unwrap().transcript.add_gap(st.sent_ms, lost);
                s.store.add_gap(st.sent_ms, lost);
                changed = true;
            }
            while st.credit >= 1.0 {
                let Some(chunk) = st.buffer.pop_front() else { break };
                st.credit -= 1.0;
                if st.conns[i].client.send_audio(&chunk).is_err() {
                    st.buffer.push_front(chunk);
                    let id = st.conns[i].id;
                    lost_connection(st, stopping, id, 1);
                    break;
                }
                st.sent_ms += config::CHUNK_MS as i64;
            }
        }

        // Messages.
        let ids: Vec<u32> = st.conns.iter().filter(|c| !c.done).map(|c| c.id).collect();
        for id in ids {
            let Some(idx) = st.conns.iter().position(|c| c.id == id) else { continue };
            match st.conns[idx].client.poll() {
                Ok(msgs) => {
                    for m in msgs {
                        match m {
                            ServerMsg::Begin { id: sid, configuration, .. } => {
                                log(&format!("{} session began: {sid}", source.as_str()));
                                s.store.add_session_id(&sid);
                                let model = configuration.as_ref().and_then(|c| c["model"].as_str()).map(|m| m.to_string());
                                if let Some(m) = model.filter(|m| m != config::MODEL) {
                                    shared.lock().unwrap().notice = Some(format!("AssemblyAI used the model \"{m}\" instead of \"{}\".", config::MODEL));
                                }
                                st.began = true;
                                st.backoff = 1;
                                changed = true;
                            }
                            ServerMsg::Turn(t) => {
                                let offset = st.conns[idx].offset_ms;
                                let has_text = !t.live_text().trim().is_empty();
                                let mut sh = shared.lock().unwrap();
                                if let Some(f) = sh.transcript.apply(id, offset, &t, source) {
                                    match source {
                                        // The microphone repeating the call (sound from the speakers): drop it.
                                        Source::Mic if sh.transcript.echo_of(&f, Source::System).is_some() => {
                                            sh.transcript.remove(f.key);
                                            log("dropped a microphone turn that echoed the call");
                                        }
                                        Source::System => {
                                            if let Some(k) = sh.transcript.echo_of(&f, Source::Mic) {
                                                sh.transcript.remove(k);
                                                s.store.remove_turn(k);
                                                log("dropped a microphone turn that echoed the call");
                                            }
                                            if let Err(e) = s.store.append_turn(f) {
                                                log(&format!("transcript write failed: {}", e.kind()));
                                            }
                                        }
                                        _ => {
                                            if let Err(e) = s.store.append_turn(f) {
                                                log(&format!("transcript write failed: {}", e.kind()));
                                            }
                                        }
                                    }
                                }
                                if has_text {
                                    s.last_speech = now;
                                    sh.countdown = None;
                                }
                                changed = true;
                            }
                            ServerMsg::Termination { session_duration_seconds, audio_duration_seconds } => {
                                log(&format!("{} session terminated: {session_duration_seconds:.0} s session, {audio_duration_seconds:.0} s audio", source.as_str()));
                                st.conns[idx].server_secs = Some(session_duration_seconds);
                                st.conns[idx].done = true;
                            }
                            ServerMsg::Error { error_code, error } => {
                                if error_code == 1000 || st.conns[idx].terminating.is_some() {
                                    st.conns[idx].done = true;
                                    continue;
                                }
                                log(&format!("{} server error code {error_code}", source.as_str()));
                                let p = explain(error_code, &error);
                                if p.auth || !p.retry {
                                    fatal_msg = Some(p.message);
                                    break 'streams;
                                }
                                let wait = if error.to_lowercase().contains("too many") { 30 } else { 1 };
                                lost_connection(st, stopping, id, wait);
                                changed = true;
                            }
                            ServerMsg::Other => {}
                        }
                    }
                }
                Err(ClientError::Closed { code, reason }) => {
                    if st.conns[idx].terminating.is_some() || code == 1000 {
                        st.conns[idx].done = true;
                    } else {
                        log(&format!("{} connection closed with code {code}", source.as_str()));
                        let p = explain(code, &reason);
                        if p.auth {
                            fatal_msg = Some(p.message);
                            break 'streams;
                        }
                        lost_connection(st, stopping, id, 1);
                    }
                    changed = true;
                }
                Err(_) => {
                    if st.conns[idx].terminating.is_some() {
                        st.conns[idx].done = true;
                    } else {
                        lost_connection(st, stopping, id, 1);
                    }
                    changed = true;
                }
            }
        }

        // Close finished connections and count their time at this stream's rate.
        for c in st.conns.iter_mut() {
            if !c.done {
                if let Some(t) = c.terminating {
                    if t.elapsed() > Duration::from_secs(config::STOP_TIMEOUT_SECS) {
                        c.done = true;
                    }
                }
            }
        }
        let month = month_key(chrono::Local::now());
        let rate = st.rate;
        st.conns.retain_mut(|c| {
            if c.done {
                c.client.close();
                let secs = c.server_secs.unwrap_or_else(|| c.opened.elapsed().as_secs_f64());
                usage.lock().unwrap().add(&month, secs, rate);
                false
            } else {
                true
            }
        });

        // A connection being opened (first, reconnect or rollover).
        if let Some((rx, rollover)) = &st.pending {
            let rollover = *rollover;
            match rx.try_recv() {
                Ok(Ok(client)) => {
                    st.pending = None;
                    st.retry_at = None;
                    let id = s.next_id;
                    s.next_id += 1;
                    if rollover {
                        for c in st.conns.iter_mut().filter(|c| c.terminating.is_none()) {
                            let _ = c.client.send_terminate();
                            c.terminating = Some(now);
                        }
                    }
                    st.conns.push(Conn { client, id, offset_ms: st.sent_ms, opened: now, terminating: None, done: false, server_secs: None });
                    if stopping {
                        let c = st.conns.last_mut().unwrap();
                        let _ = c.client.send_terminate();
                        c.terminating = Some(now);
                    }
                    changed = true;
                }
                Ok(Err(ClientError::Auth(m))) => {
                    st.pending = None;
                    fatal_msg = Some(m);
                    break 'streams;
                }
                Ok(Err(e)) => {
                    st.pending = None;
                    let msg = match e {
                        ClientError::Network(m) | ClientError::Auth(m) => m,
                        ClientError::Closed { reason, .. } => reason,
                    };
                    if !stopping {
                        let wait = st.backoff;
                        st.retry_at = Some(now + Duration::from_secs(wait));
                        st.backoff = (st.backoff * 2).min(30);
                        shared.lock().unwrap().notice = Some(msg);
                        changed = true;
                    }
                }
                Err(_) => {}
            }
        } else if let Some(t) = st.retry_at {
            if now >= t && !stopping {
                st.retry_at = None;
                open_connection(st, &key, connector, false);
            }
        } else if !stopping {
            // Roll over before the provider's 3-hour limit, without losing audio.
            let age = st.active_index().map(|i| st.conns[i].opened.elapsed().as_secs());
            if age.map(|a| a >= config::ROLLOVER_AFTER_SECS).unwrap_or(false) {
                log(&format!("{} stream rolling over to a new connection", source.as_str()));
                open_connection(st, &key, connector, true);
            }
        }
    }
    s.streams = streams;
    if let Some(m) = fatal_msg {
        fatal(s, shared, m);
        return true;
    }
    update_status(s, shared);

    // 4. Copy the transcript to the export folder every 10 s.
    if s.cfg.export_dir.is_some() && now.duration_since(s.last_export) >= EXPORT_EVERY {
        export(s, shared);
    }

    // 5. Silence: count down 30 s after N minutes without speech, then stop.
    if !stopping && s.cfg.silence_minutes > 0 {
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

fn fatal(s: &mut Session, shared: &Arc<Mutex<Shared>>, msg: String) {
    log("session stopped by an error");
    stop(s, shared);
    shared.lock().unwrap().status = Status::Error(msg);
}

fn stop(s: &mut Session, shared: &Arc<Mutex<Shared>>) {
    if s.stopping.is_some() {
        return;
    }
    s.audio.stop();
    let now = Instant::now();
    s.stopping = Some(now);
    for st in s.streams.iter_mut() {
        // What's already recorded still goes out before Terminate.
        if let Some(i) = st.active_index() {
            while let Some(chunk) = st.buffer.pop_front() {
                if st.conns[i].client.send_audio(&chunk).is_err() {
                    break;
                }
            }
        }
        st.retry_at = None;
        for c in st.conns.iter_mut().filter(|c| c.terminating.is_none() && !c.done) {
            let _ = c.client.send_terminate();
            c.terminating = Some(now);
        }
    }
    let mut sh = shared.lock().unwrap();
    sh.status = Status::Stopping;
    sh.countdown = None;
}

fn finish(s: &mut Session, shared: &Arc<Mutex<Shared>>, usage: &Arc<Mutex<UsageTracker>>) {
    let month = month_key(chrono::Local::now());
    for st in s.streams.iter_mut() {
        for c in st.conns.iter_mut() {
            c.client.close();
            let secs = c.server_secs.unwrap_or_else(|| c.opened.elapsed().as_secs_f64());
            usage.lock().unwrap().add(&month, secs, st.rate);
        }
        st.conns.clear();
    }
    let _ = s.store.finish(s.started.elapsed().as_secs_f64());
    export(s, shared);
    log("session finished");
    let mut sh = shared.lock().unwrap();
    if !matches!(sh.status, Status::Error(_)) {
        sh.status = Status::Idle;
    }
    sh.transcript.partials.clear();
    sh.started = None;
    sh.countdown = None;
    sh.mic_level = 0.0;
    sh.sys_level = 0.0;
    sh.capturing = (false, false);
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
        let result = match connector(&api_key, &protocol::url(false)) {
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
                usage.lock().unwrap().add(&month_key(chrono::Local::now()), server_secs.unwrap_or_else(|| t0.elapsed().as_secs_f64()), config::RATE_PLAIN_PER_HOUR);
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
