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
/// Makes the audio input for a session (the Mac's microphone and system audio; a fake in tests).
type AudioFactory = Arc<dyn Fn() -> Box<dyn AudioInput> + Send + Sync>;
/// A connection being opened: its result arrives here; `true` when it is a rollover.
type Pending = (Receiver<Result<Box<dyn StreamClient>, ClientError>>, bool);

/// One AssemblyAI stream (microphone, call audio, or both mixed).
struct Stream {
    source: Source,
    conns: Vec<Conn>,
    pending: Option<Pending>,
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
    /// Connection age that triggers a rollover (`config::ROLLOVER_AFTER_SECS`).
    rollover_after: u64,
}

fn real_connector() -> Connector {
    Box::new(|key: &str, url: &str| client::connect(key, url).map(|c| Box::new(c) as Box<dyn StreamClient>))
}

pub fn start(ctx: egui::Context, data_dir: PathBuf) -> Service {
    let audio: AudioFactory = Arc::new(|| Box::new(MacAudio) as Box<dyn AudioInput>);
    start_with(ctx, data_dir, Arc::new(real_connector()), audio)
}

fn new_shared() -> Shared {
    Shared {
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
    }
}

fn start_with(ctx: egui::Context, data_dir: PathBuf, connector: Arc<Connector>, audio: AudioFactory) -> Service {
    super::set_log_dir(&data_dir);
    let (tx, rx) = channel::<Cmd>();
    let shared = Arc::new(Mutex::new(new_shared()));
    let usage = Arc::new(Mutex::new(UsageTracker::load(&data_dir)));
    let (sh, us) = (shared.clone(), usage.clone());
    std::thread::Builder::new()
        .name("transcription".into())
        .spawn(move || run(rx, sh, us, ctx, connector, audio))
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

fn run(rx: Receiver<Cmd>, shared: Arc<Mutex<Shared>>, usage: Arc<Mutex<UsageTracker>>, ctx: egui::Context, connector: Arc<Connector>, audio: AudioFactory) {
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
                        session = begin(cfg, &shared, &connector, audio());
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

fn begin(cfg: StartConfig, shared: &Arc<Mutex<Shared>>, connector: &Arc<Connector>, mut audio: Box<dyn AudioInput>) -> Option<Session> {
    let dir = store::folder(&cfg.data_dir);
    let store = match TranscriptStore::create(&dir, cfg.event.clone(), cfg.keep_audio) {
        Ok(s) => s,
        Err(e) => {
            shared.lock().unwrap().status = Status::Error(format!("Couldn't create the transcript file ({e})."));
            return None;
        }
    };
    let notice = match audio.start(cfg.mode, &cfg.mic_uid, cfg.aec) {
        Ok(n) => n,
        Err(e) => {
            // No session: leave no empty transcript behind.
            store.discard();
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
        rollover_after: config::ROLLOVER_AFTER_SECS,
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
            if age.map(|a| a >= s.rollover_after).unwrap_or(false) {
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

/// How long "Test connection" waits for AssemblyAI (shorter in unit tests).
#[cfg(not(test))]
const TEST_WAIT: Duration = Duration::from_secs(8);
#[cfg(test)]
const TEST_WAIT: Duration = Duration::from_millis(300);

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
                while t0.elapsed() < TEST_WAIT {
                    match c.poll() {
                        Ok(msgs) => {
                            for m in msgs {
                                match m {
                                    ServerMsg::Begin { .. } => {
                                        ok = Some(Ok(format!("Connected to {} — the key works.", config::HOST)));
                                        // Half a second of silence, then end the session.
                                        for _ in 0..10 {
                                            let _ = c.send_audio(&[0u8; config::CHUNK_SAMPLES * 2]);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcribe::protocol::{parse, Turn};
    use std::collections::VecDeque;

    // ------------------------------------------------------------------ fakes

    /// One fake WebSocket: what the server will answer, and what the client sent.
    #[derive(Default)]
    struct Wire {
        inbox: VecDeque<Result<Vec<ServerMsg>, ClientError>>,
        audio: usize,
        terminated: usize,
        closed: bool,
        fail_send: bool,
    }
    type W = Arc<Mutex<Wire>>;

    struct FakeClient(W);
    impl StreamClient for FakeClient {
        fn send_audio(&mut self, _pcm: &[u8]) -> Result<(), ClientError> {
            let mut w = self.0.lock().unwrap();
            if w.fail_send {
                return Err(ClientError::Network("broken pipe".into()));
            }
            w.audio += 1;
            Ok(())
        }
        fn send_terminate(&mut self) -> Result<(), ClientError> {
            self.0.lock().unwrap().terminated += 1;
            Ok(())
        }
        fn poll(&mut self) -> Result<Vec<ServerMsg>, ClientError> {
            self.0.lock().unwrap().inbox.pop_front().unwrap_or(Ok(Vec::new()))
        }
        fn close(&mut self) {
            self.0.lock().unwrap().closed = true;
        }
    }

    /// The fake AssemblyAI: one list of connections per kind (with / without speaker labels).
    #[derive(Default)]
    struct Net {
        labels: Vec<W>,
        plain: Vec<W>,
        refuse_labels: VecDeque<ClientError>,
        refuse_plain: VecDeque<ClientError>,
        /// Messages every new connection starts with.
        greet: Vec<ServerMsg>,
    }
    type N = Arc<Mutex<Net>>;

    fn connector(net: N) -> Arc<Connector> {
        Arc::new(Box::new(move |key: &str, url: &str| {
            assert_eq!(key, "k");
            let mut n = net.lock().unwrap();
            let labels = url.contains("speaker_labels=true");
            let refused = if labels { n.refuse_labels.pop_front() } else { n.refuse_plain.pop_front() };
            if let Some(e) = refused {
                return Err(e);
            }
            let w: W = Arc::new(Mutex::new(Wire::default()));
            if !n.greet.is_empty() {
                let g = n.greet.clone();
                w.lock().unwrap().inbox.push_back(Ok(g));
            }
            if labels { n.labels.push(w.clone()) } else { n.plain.push(w.clone()) }
            Ok(Box::new(FakeClient(w)) as Box<dyn StreamClient>)
        }))
    }

    #[derive(Default)]
    struct AudioCtl {
        start: Option<Result<String, String>>,
        mic_fill: f32,
        sys_fill: f32,
        restarts: Vec<(u8, String, bool)>,
        age: [Option<f64>; 2],
        aec: bool,
        stopped: bool,
    }
    type A = Arc<Mutex<AudioCtl>>;
    struct FakeAudio(A);
    impl AudioInput for FakeAudio {
        fn start(&mut self, _mode: u8, _mic_uid: &str, _aec: bool) -> Result<String, String> {
            self.0.lock().unwrap().start.clone().unwrap_or(Ok(String::new()))
        }
        fn stop(&mut self) {
            self.0.lock().unwrap().stopped = true;
        }
        fn restart(&mut self, source: u8, mic_uid: &str, aec: bool) {
            self.0.lock().unwrap().restarts.push((source, mic_uid.to_string(), aec));
        }
        fn age_ms(&self, source: u8) -> Option<f64> {
            self.0.lock().unwrap().age[source as usize]
        }
        fn echo_cancelling(&self) -> bool {
            self.0.lock().unwrap().aec
        }
        fn pop(&mut self, n: usize) -> (Vec<f32>, Vec<f32>) {
            let a = self.0.lock().unwrap();
            (vec![a.mic_fill; n], vec![a.sys_fill; n])
        }
    }

    fn audio_ctl() -> A {
        Arc::new(Mutex::new(AudioCtl { mic_fill: 0.1, sys_fill: 0.05, ..Default::default() }))
    }

    fn tmp(name: &str) -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let d = std::env::temp_dir().join(format!("bn-svc-{}-{name}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn config(dir: &std::path::Path, mode: u8, separate: bool) -> StartConfig {
        StartConfig {
            api_key: "k".into(),
            mode,
            separate,
            mic_uid: String::new(),
            aec: true,
            silence_minutes: 5,
            keep_audio: false,
            data_dir: dir.to_path_buf(),
            event: Some("Weekly sync".into()),
            trigger: Trigger::Manual,
            export_dir: None,
            rate_labels: 0.42,
            rate_plain: 0.30,
        }
    }

    struct Rig {
        s: Session,
        shared: Arc<Mutex<Shared>>,
        usage: Arc<Mutex<UsageTracker>>,
        conn: Arc<Connector>,
        net: N,
        audio: A,
        dir: PathBuf,
    }

    impl Rig {
        fn new(mode: u8, separate: bool, tweak: impl FnOnce(&mut StartConfig, &mut Net)) -> Rig {
            let dir = tmp("rig");
            let mut cfg = config(&dir, mode, separate);
            let mut n = Net::default();
            tweak(&mut cfg, &mut n);
            let net: N = Arc::new(Mutex::new(n));
            let conn = connector(net.clone());
            let audio = audio_ctl();
            let shared = Arc::new(Mutex::new(new_shared()));
            let usage = Arc::new(Mutex::new(UsageTracker::load(&dir)));
            let s = begin(cfg, &shared, &conn, Box::new(FakeAudio(audio.clone()))).expect("session");
            Rig { s, shared, usage, conn, net, audio, dir }
        }
        fn tick(&mut self) -> bool {
            tick(&mut self.s, &self.shared, &self.usage, &self.conn)
        }
        /// Tick until `f` holds (fails the test after ~2 s).
        fn until(&mut self, what: &str, f: impl Fn(&Rig) -> bool) {
            for _ in 0..400 {
                self.tick();
                if f(self) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            panic!("timed out waiting for {what}");
        }
        fn connected(&mut self) {
            let want = self.s.streams.len();
            self.until("connections", |r| r.s.streams.iter().filter(|st| st.active_index().is_some()).count() == want);
        }
        fn status(&self) -> Status {
            self.shared.lock().unwrap().status.clone()
        }
        fn notice(&self) -> Option<String> {
            self.shared.lock().unwrap().notice.clone()
        }
        fn wire(&self, labels: bool, i: usize) -> W {
            let n = self.net.lock().unwrap();
            if labels { n.labels[i].clone() } else { n.plain[i].clone() }
        }
        fn say(&self, labels: bool, i: usize, msgs: Vec<ServerMsg>) {
            self.wire(labels, i).lock().unwrap().inbox.push_back(Ok(msgs));
        }
        fn fail(&self, labels: bool, i: usize, e: ClientError) {
            self.wire(labels, i).lock().unwrap().inbox.push_back(Err(e));
        }
        fn md(&self) -> String {
            std::fs::read_to_string(&self.s.store.md).unwrap()
        }
    }

    fn begin_msg(model: &str) -> ServerMsg {
        parse(&format!(r#"{{"type":"Begin","id":"sess-1","expires_at":1,"configuration":{{"model":"{model}"}}}}"#)).unwrap()
    }

    fn turn(order: i64, fin: bool, speaker: &str, start: i64, text: &str) -> ServerMsg {
        let t: Turn = match parse(&format!(
            r#"{{"type":"Turn","turn_order":{order},"end_of_turn":{fin},"turn_is_formatted":{fin},"transcript":"{text}","utterance":"{text}","language_code":"it","speaker_label":"{speaker}","words":[{{"text":"x","start":{start},"end":{e}}}]}}"#,
            e = start + 400
        ))
        .unwrap()
        {
            ServerMsg::Turn(t) => t,
            _ => unreachable!(),
        };
        ServerMsg::Turn(t)
    }

    fn err(code: i64, text: &str) -> ServerMsg {
        ServerMsg::Error { error_code: code, error: text.into() }
    }

    fn ago(d: Duration) -> Instant {
        Instant::now().checked_sub(d).unwrap_or_else(Instant::now)
    }

    // ------------------------------------------------------------------ tests

    #[test]
    fn separate_sides_go_live_and_transcribe_with_echo_removal() {
        let mut r = Rig::new(0, true, |_, _| {});
        assert_eq!(r.s.streams.len(), 2);
        assert_eq!(r.status(), Status::Connecting);
        {
            let sh = r.shared.lock().unwrap();
            assert_eq!(sh.capturing, (true, true));
            assert!(sh.separate && sh.files.is_some() && sh.active());
            assert_eq!(sh.trigger, Some(Trigger::Manual));
        }
        r.connected();
        // The microphone session has no speaker labels; the call audio has them.
        let kinds = {
            let n = r.net.lock().unwrap();
            (n.plain.len(), n.labels.len())
        };
        assert_eq!(kinds, (1, 1));
        r.say(false, 0, vec![begin_msg(config::MODEL)]);
        r.say(true, 0, vec![begin_msg("other-model"), ServerMsg::Other]);
        r.until("live", |r| r.status() == Status::Live);
        assert!(r.notice().unwrap().contains("other-model"));
        // Audio flows to both connections at real-time pace.
        r.until("audio sent", |r| r.wire(false, 0).lock().unwrap().audio > 2 && r.wire(true, 0).lock().unwrap().audio > 2);
        assert!(r.shared.lock().unwrap().mic_level > 0.0);

        // A partial then a final turn from the call.
        r.say(true, 0, vec![turn(0, false, "A", 1000, "we shipped the")]);
        r.until("partial", |r| !r.shared.lock().unwrap().transcript.partials.is_empty());
        r.say(true, 0, vec![turn(0, true, "A", 1000, "we shipped the pilot on Monday morning")]);
        r.until("final", |r| r.md().contains("we shipped the pilot"));
        // The microphone hears the same words from the speakers: dropped.
        r.say(false, 0, vec![turn(0, true, "B", 1300, "We shipped the pilot on Monday morning.")]);
        r.until("mic echo handled", |r| r.wire(false, 0).lock().unwrap().inbox.is_empty());
        r.tick();
        assert_eq!(r.shared.lock().unwrap().transcript.entries.len(), 1);
        assert!(!r.md().contains("**Me**"));
        // My own words stay.
        r.say(false, 0, vec![turn(1, true, "B", 5000, "great news thanks everyone here")]);
        r.until("mine", |r| r.md().contains("**Me**"));
        // The call later repeats what the microphone said first: the microphone turn goes.
        r.say(true, 0, vec![turn(1, true, "A", 5200, "great news thanks everyone here")]);
        r.until("call echo handled", |r| r.wire(true, 0).lock().unwrap().inbox.is_empty());
        r.tick();
        assert!(!r.md().contains("**Me**"));
        assert_eq!(r.shared.lock().unwrap().transcript.entries.len(), 2);

        // Stop: Terminate is sent, Termination closes, the session finishes and is billed.
        stop(&mut r.s, &r.shared);
        stop(&mut r.s, &r.shared); // a second Stop changes nothing
        assert_eq!(r.status(), Status::Stopping);
        assert!(r.audio.lock().unwrap().stopped);
        assert_eq!(r.wire(true, 0).lock().unwrap().terminated, 1);
        r.say(true, 0, vec![ServerMsg::Termination { audio_duration_seconds: 3600.0, session_duration_seconds: 3600.0 }]);
        r.say(false, 0, vec![ServerMsg::Termination { audio_duration_seconds: 3600.0, session_duration_seconds: 3600.0 }]);
        r.until("closed", |r| r.s.streams.iter().all(|st| st.conns.is_empty()));
        assert!(r.wire(true, 0).lock().unwrap().closed);
        let month = month_key(chrono::Local::now());
        assert!((r.usage.lock().unwrap().cost(&month, 0.42) - 0.72).abs() < 1e-6, "mic at $0.30/h + call at $0.42/h");
        finish(&mut r.s, &r.shared, &r.usage);
        assert_eq!(r.status(), Status::Idle);
        assert!(r.md().contains("Duration:") && !r.md().contains("(in progress)"));
        assert_eq!(r.shared.lock().unwrap().capturing, (false, false));
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[test]
    fn mixed_and_single_source_modes() {
        let mut r = Rig::new(0, false, |_, n| n.greet = vec![begin_msg(config::MODEL)]);
        assert_eq!(r.s.streams.len(), 1);
        assert_eq!(r.s.streams[0].source, Source::Mixed);
        r.connected();
        r.until("live", |r| r.status() == Status::Live);
        r.say(true, 0, vec![turn(0, true, "A", 0, "hello from both sides")]);
        r.until("written", |r| r.md().contains("Speaker A"));

        let r1 = Rig::new(1, true, |_, _| {});
        assert_eq!(r1.s.streams.iter().map(|s| s.source).collect::<Vec<_>>(), vec![Source::Mic]);
        assert_eq!(r1.shared.lock().unwrap().capturing, (true, false));
        // System audio only: an all-zero microphone isn't watched.
        let mut r2 = Rig::new(2, true, |_, _| {});
        assert_eq!(r2.s.streams.iter().map(|s| s.source).collect::<Vec<_>>(), vec![Source::System]);
        r2.audio.lock().unwrap().mic_fill = 0.0;
        std::thread::sleep(Duration::from_millis(60));
        r2.tick();
        assert!(r2.s.mic_digital_silence.is_none());
    }

    #[test]
    fn begin_reports_problems() {
        let dir = tmp("begin");
        let shared = Arc::new(Mutex::new(new_shared()));
        let net: N = Default::default();
        let conn = connector(net);
        // The transcript folder can't be made (a file is in the way).
        let blocked = dir.join("file");
        std::fs::write(&blocked, "x").unwrap();
        let a = audio_ctl();
        assert!(begin(config(&blocked, 0, true), &shared, &conn, Box::new(FakeAudio(a.clone()))).is_none());
        assert!(matches!(shared.lock().unwrap().status.clone(), Status::Error(m) if m.contains("transcript file")));
        // Audio can't start.
        a.lock().unwrap().start = Some(Err("No audio input could be started.".into()));
        let mut keep_audio = config(&dir, 0, true);
        keep_audio.keep_audio = true;
        assert!(begin(keep_audio, &shared, &conn, Box::new(FakeAudio(a.clone()))).is_none());
        assert_eq!(shared.lock().unwrap().status, Status::Error("No audio input could be started.".into()));
        let left: Vec<_> = std::fs::read_dir(store::folder(&dir)).map(|d| d.flatten().map(|e| e.file_name()).collect()).unwrap_or_default();
        assert!(left.is_empty(), "no empty transcript (.md, .json, .wav) is left behind: {left:?}");
        // Partial success is a notice.
        a.lock().unwrap().start = Some(Ok("microphone only".into()));
        a.lock().unwrap().aec = true;
        let s = begin(config(&dir, 0, true), &shared, &conn, Box::new(FakeAudio(a))).unwrap();
        let sh = shared.lock().unwrap();
        assert_eq!(sh.notice.as_deref(), Some("microphone only"));
        assert!(sh.echo_cancelling);
        drop(s);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn server_errors_retry_or_stop() {
        let mut r = Rig::new(2, true, |_, n| n.greet = vec![begin_msg(config::MODEL)]);
        r.connected();
        r.until("live", |r| r.status() == Status::Live);
        // Normal close code 1000 just ends the connection, then it reconnects after the backoff.
        r.say(true, 0, vec![err(1000, "")]);
        r.until("done", |r| r.s.streams[0].conns.is_empty());
        let st = &r.s.streams[0];
        assert!(st.retry_at.is_none() && st.pending.is_none(), "a normal close isn't retried");

        // A server error that can be retried: backoff, Reconnecting, then a new connection.
        let mut r = Rig::new(2, true, |_, n| n.greet = vec![begin_msg(config::MODEL)]);
        r.connected();
        r.until("live", |r| r.status() == Status::Live);
        r.say(true, 0, vec![err(3005, "server error")]);
        r.until("retry planned", |r| r.s.streams[0].retry_at.is_some());
        assert_eq!(r.status(), Status::Reconnecting);
        assert_eq!(r.s.streams[0].backoff, 2);
        r.s.streams[0].retry_at = Some(Instant::now());
        r.until("reconnected", |r| r.net.lock().unwrap().labels.len() == 2 && r.s.streams[0].active_index().is_some());
        r.until("live again", |r| r.status() == Status::Live);
        assert_eq!(r.s.streams[0].backoff, 1, "Begin resets the backoff");

        // Too many sessions: wait 30 s.
        r.say(true, 1, vec![err(1008, "Too many concurrent sessions")]);
        r.until("retry", |r| r.s.streams[0].retry_at.is_some());
        let wait = r.s.streams[0].retry_at.unwrap() - Instant::now();
        assert!(wait > Duration::from_secs(25));

        // A refused key stops the session with a message.
        let mut r = Rig::new(2, true, |_, n| n.greet = vec![begin_msg(config::MODEL)]);
        r.connected();
        r.say(true, 0, vec![err(1008, "Unauthorized Connection: Invalid API key")]);
        r.until("error", |r| matches!(r.status(), Status::Error(_)));
        assert!(r.s.stopping.is_some());
        // Errors after Terminate are just the end of the connection.
        let mut r = Rig::new(2, true, |_, _| {});
        r.connected();
        stop(&mut r.s, &r.shared);
        r.say(true, 0, vec![err(3005, "late")]);
        r.until("done", |r| r.s.streams[0].conns.is_empty());
        assert_eq!(r.status(), Status::Stopping);
    }

    #[test]
    fn closed_and_broken_connections() {
        // Closed 1000 → done; closed with a retryable code → retry; refused key → error.
        let mut r = Rig::new(2, true, |_, _| {});
        r.connected();
        r.fail(true, 0, ClientError::Closed { code: 1000, reason: String::new() });
        r.until("done", |r| r.s.streams[0].conns.is_empty());
        assert!(r.s.streams[0].retry_at.is_none());

        let mut r = Rig::new(2, true, |_, _| {});
        r.connected();
        r.fail(true, 0, ClientError::Closed { code: 3006, reason: "inactivity".into() });
        r.until("retry", |r| r.s.streams[0].retry_at.is_some());
        assert_eq!(r.status(), Status::Reconnecting, "retrying before the first Begin");

        let mut r = Rig::new(2, true, |_, _| {});
        r.connected();
        r.fail(true, 0, ClientError::Closed { code: 1008, reason: "Invalid API key".into() });
        r.until("error", |r| matches!(r.status(), Status::Error(_)));

        // Network trouble → retry; while terminating → just done.
        let mut r = Rig::new(2, true, |_, _| {});
        r.connected();
        r.fail(true, 0, ClientError::Network("reset".into()));
        r.until("retry", |r| r.s.streams[0].retry_at.is_some());
        let mut r = Rig::new(2, true, |_, _| {});
        r.connected();
        stop(&mut r.s, &r.shared);
        r.fail(true, 0, ClientError::Network("reset".into()));
        r.until("done", |r| r.s.streams[0].conns.is_empty());
        let mut r = Rig::new(2, true, |_, _| {});
        r.connected();
        stop(&mut r.s, &r.shared);
        r.fail(true, 0, ClientError::Closed { code: 3006, reason: String::new() });
        r.until("done", |r| r.s.streams[0].conns.is_empty());

        // Sending fails: the chunk is kept and the connection is replaced.
        let mut r = Rig::new(2, true, |_, _| {});
        r.connected();
        r.wire(true, 0).lock().unwrap().fail_send = true;
        r.until("retry", |r| r.s.streams[0].retry_at.is_some());
        assert!(!r.s.streams[0].buffer.is_empty());
    }

    #[test]
    fn opening_a_connection_can_fail() {
        // Refused key at the handshake: stop with its message.
        let mut r = Rig::new(2, true, |_, n| n.refuse_labels.push_back(ClientError::Auth("Bad key".into())));
        r.until("error", |r| r.status() == Status::Error("Bad key".into()));
        // Network trouble: notice and retry later; a Closed answer carries its reason.
        let mut r = Rig::new(2, true, |_, n| {
            n.refuse_labels.push_back(ClientError::Network("no route".into()));
            n.refuse_labels.push_back(ClientError::Closed { code: 1011, reason: "closed early".into() });
        });
        r.until("retry", |r| r.s.streams[0].retry_at.is_some());
        assert_eq!(r.notice().as_deref(), Some("no route"));
        assert_eq!(r.status(), Status::Reconnecting);
        r.s.streams[0].retry_at = Some(Instant::now());
        r.until("second failure", |r| r.notice().as_deref() == Some("closed early"));
        r.s.streams[0].retry_at = Some(Instant::now());
        r.connected();
        // A connection that opens after Stop is terminated right away.
        let mut r = Rig::new(2, true, |_, _| {});
        stop(&mut r.s, &r.shared);
        r.until("opened", |r| !r.net.lock().unwrap().labels.is_empty() && r.s.streams[0].pending.is_none());
        assert_eq!(r.wire(true, 0).lock().unwrap().terminated, 1);
        // A failure after Stop isn't retried.
        let mut r = Rig::new(2, true, |_, n| n.refuse_labels.push_back(ClientError::Network("x".into())));
        stop(&mut r.s, &r.shared);
        r.until("pending done", |r| r.s.streams[0].pending.is_none());
        assert!(r.s.streams[0].retry_at.is_none());
    }

    #[test]
    fn long_outage_leaves_a_gap_and_rollover_keeps_audio() {
        let mut r = Rig::new(2, true, |_, n| n.refuse_labels.push_back(ClientError::Network("offline".into())));
        r.until("retry", |r| r.s.streams[0].retry_at.is_some());
        // More than 60 s of audio waiting: the oldest is dropped and counted.
        let max = config::RECONNECT_BUFFER_SECS * 1000 / config::CHUNK_MS as usize;
        let st = &mut r.s.streams[0];
        for _ in 0..max + 20 {
            st.buffer.push_back(vec![0u8; 1600]);
        }
        r.tick();
        assert_eq!(r.s.streams[0].buffer.len(), max);
        assert!(r.s.streams[0].dropped_secs >= 1.0);
        r.s.streams[0].retry_at = Some(Instant::now());
        r.connected();
        r.until("gap", |r| r.shared.lock().unwrap().transcript.entries.iter().any(|e| matches!(e, crate::transcribe::model::Entry::Gap { .. })));
        assert!(r.md().contains("audio gap"));

        // Rollover: a second connection opens, the first gets Terminate and later times out.
        r.s.rollover_after = 0;
        r.until("rollover", |r| r.net.lock().unwrap().labels.len() == 2 && r.s.streams[0].pending.is_none());
        r.s.rollover_after = u64::MAX;
        assert_eq!(r.wire(true, 0).lock().unwrap().terminated, 1);
        assert_eq!(r.s.streams[0].conns.len(), 2);
        let off = r.s.streams[0].conns[1].offset_ms;
        assert!(off > 0, "the new connection continues the timeline");
        r.s.streams[0].conns[0].terminating = Some(ago(Duration::from_secs(config::STOP_TIMEOUT_SECS + 1)));
        r.tick();
        assert_eq!(r.s.streams[0].conns.len(), 1);
        assert!(r.wire(true, 0).lock().unwrap().closed);
    }

    #[test]
    fn silence_counts_down_then_stops() {
        let mut r = Rig::new(2, true, |c, _| c.silence_minutes = 1);
        r.connected();
        r.s.last_speech = ago(Duration::from_secs(61));
        r.tick();
        assert!(r.shared.lock().unwrap().countdown.is_some());
        // Speech cancels the countdown.
        r.say(true, 0, vec![turn(0, false, "A", 0, "still here")]);
        r.until("speech", |r| r.shared.lock().unwrap().countdown.is_none());
        r.s.last_speech = ago(Duration::from_secs(61));
        r.tick();
        r.shared.lock().unwrap().countdown = Some(ago(Duration::from_millis(1)));
        assert!(r.tick());
        assert_eq!(r.status(), Status::Stopping);
    }

    #[test]
    fn watchdog_restarts_stalled_audio_and_handles_a_silent_microphone() {
        let mut r = Rig::new(0, true, |_, _| {});
        r.audio.lock().unwrap().age = [Some(5000.0), Some(10.0)];
        r.s.last_watchdog = ago(Duration::from_secs(2));
        r.s.last_level_log = ago(Duration::from_secs(31));
        r.tick();
        assert_eq!(r.audio.lock().unwrap().restarts, vec![(0, String::new(), true)]);
        // Not again within 8 s.
        r.s.last_watchdog = ago(Duration::from_secs(2));
        r.tick();
        assert_eq!(r.audio.lock().unwrap().restarts.len(), 1);

        // Exact zeros from the microphone: first retry without echo cancellation, then a notice.
        r.audio.lock().unwrap().age = [None, None];
        r.audio.lock().unwrap().mic_fill = 0.0;
        std::thread::sleep(Duration::from_millis(60));
        r.tick();
        assert!(r.s.mic_digital_silence.is_some());
        r.s.mic_digital_silence = Some(ago(Duration::from_secs(5)));
        r.s.last_watchdog = ago(Duration::from_secs(2));
        r.tick();
        assert!(!r.s.cfg.aec);
        assert_eq!(r.audio.lock().unwrap().restarts.last().unwrap(), &(0, String::new(), false));
        assert!(r.notice().unwrap().contains("Echo cancellation"));
        r.s.mic_digital_silence = Some(ago(Duration::from_secs(5)));
        r.s.last_watchdog = ago(Duration::from_secs(2));
        r.tick();
        assert!(r.notice().unwrap().contains("microphone is silent"));
        // Sound again clears the timer.
        r.audio.lock().unwrap().mic_fill = 0.2;
        std::thread::sleep(Duration::from_millis(60));
        r.tick();
        assert!(r.s.mic_digital_silence.is_none());
        // Muted: zeros are expected.
        r.s.mic_muted = true;
        std::thread::sleep(Duration::from_millis(60));
        r.tick();
        assert!(r.s.mic_digital_silence.is_none());
    }

    #[test]
    fn transcript_is_copied_to_the_export_folder() {
        let out = tmp("export");
        let mut r = Rig::new(2, true, |c, _| c.export_dir = Some(out.clone()));
        assert!(out.join(r.s.store.md.file_name().unwrap()).exists(), "copied at the start");
        // A folder that can't be made: one notice, then cleared once it works again.
        let blocked = out.join("file");
        std::fs::write(&blocked, "x").unwrap();
        r.s.cfg.export_dir = Some(blocked.join("sub"));
        r.s.last_export = ago(EXPORT_EVERY + Duration::from_secs(1));
        r.tick();
        assert!(r.notice().unwrap().contains("Couldn't copy"));
        r.s.last_export = ago(EXPORT_EVERY + Duration::from_secs(1));
        r.tick();
        assert!(r.s.export_failed);
        r.s.cfg.export_dir = Some(out.clone());
        r.s.last_export = ago(EXPORT_EVERY + Duration::from_secs(1));
        r.tick();
        assert!(r.notice().is_none() && !r.s.export_failed);
        let _ = std::fs::remove_dir_all(out);
    }

    #[test]
    fn finish_keeps_an_error_and_bills_open_connections() {
        let mut r = Rig::new(2, true, |_, _| {});
        r.connected();
        fatal(&mut r.s, &r.shared, "boom".into());
        finish(&mut r.s, &r.shared, &r.usage);
        assert_eq!(r.status(), Status::Error("boom".into()));
        assert!(r.wire(true, 0).lock().unwrap().closed);
        assert!(r.usage.lock().unwrap().hours(&month_key(chrono::Local::now())) > 0.0);
    }

    // ------------------------------------------------------------------ the thread

    fn wait(what: &str, f: impl Fn() -> bool) {
        for _ in 0..600 {
            if f() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out waiting for {what}");
    }

    #[test]
    fn commands_drive_the_session_thread() {
        let dir = tmp("thread");
        let net: N = Arc::new(Mutex::new(Net { greet: vec![begin_msg(config::MODEL)], ..Default::default() }));
        let a = audio_ctl();
        let a2 = a.clone();
        let svc = start_with(egui::Context::default(), dir.clone(), connector(net.clone()), Arc::new(move || Box::new(FakeAudio(a2.clone())) as Box<dyn AudioInput>));
        let sh = svc.shared.clone();
        svc.send(Cmd::Start(config(&dir, 0, true)));
        svc.send(Cmd::Start(config(&dir, 0, true))); // ignored while one runs
        wait("live", || sh.lock().unwrap().status == Status::Live);
        svc.send(Cmd::MuteMic(true));
        wait("muted", || sh.lock().unwrap().mic_muted);
        svc.send(Cmd::SwitchMic { uid: "usb-mic".into(), aec: false });
        wait("switched", || a.lock().unwrap().restarts.iter().any(|r| r.1 == "usb-mic"));
        let labels = net.lock().unwrap().labels[0].clone();
        labels.lock().unwrap().inbox.push_back(Ok(vec![turn(0, true, "A", 0, "hello there everyone")]));
        wait("turn", || !sh.lock().unwrap().transcript.entries.is_empty());
        svc.send(Cmd::Rename { label: "A".into(), name: "Giulia".into() });
        wait("renamed", || sh.lock().unwrap().transcript.speaker_name("A") == "Giulia");
        svc.send(Cmd::KeepGoing);
        svc.send(Cmd::ClearView);
        wait("cleared", || sh.lock().unwrap().transcript.entries.is_empty());
        svc.send(Cmd::Stop);
        wait("stopping", || sh.lock().unwrap().status == Status::Stopping);
        // No Termination arrives: the session ends after the stop timeout anyway… unless the
        // connections answer. Answer them to keep the test fast.
        let wires: Vec<W> = {
            let n = net.lock().unwrap();
            n.labels.iter().chain(n.plain.iter()).cloned().collect()
        };
        for w in wires {
            w.lock().unwrap().inbox.push_back(Ok(vec![ServerMsg::Termination { audio_duration_seconds: 1.0, session_duration_seconds: 1.0 }]));
        }
        wait("idle", || sh.lock().unwrap().status == Status::Idle);
        let md = std::fs::read_dir(crate::transcribe::store::folder(&dir)).unwrap().flatten().find(|e| e.path().extension().map(|x| x == "md").unwrap_or(false)).unwrap();
        assert!(std::fs::read_to_string(md.path()).unwrap().contains("**Giulia**"));
        // Commands without a session are harmless.
        svc.send(Cmd::KeepGoing);
        svc.send(Cmd::Stop);
        svc.send(Cmd::MuteMic(false));
        svc.send(Cmd::SwitchMic { uid: String::new(), aec: true });
        svc.send(Cmd::Rename { label: "B".into(), name: "Marco".into() });
        wait("unmuted", || !sh.lock().unwrap().mic_muted);
        // Closing the app ends the thread (with a session running, too).
        svc.send(Cmd::Start(config(&dir, 2, true)));
        wait("live", || sh.lock().unwrap().status == Status::Live);
        drop(svc);
        std::thread::sleep(Duration::from_millis(50));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn stop_times_out_without_an_answer() {
        let dir = tmp("timeout");
        let net: N = Default::default();
        let a = audio_ctl();
        let svc = start_with(egui::Context::default(), dir.clone(), connector(net.clone()), Arc::new(move || Box::new(FakeAudio(a.clone())) as Box<dyn AudioInput>));
        svc.send(Cmd::Start(config(&dir, 2, true)));
        wait("connected", || !net.lock().unwrap().labels.is_empty());
        std::thread::sleep(Duration::from_millis(30));
        svc.send(Cmd::Stop);
        // Short-circuit the 6-second wait by marking the connection done on its side.
        net.lock().unwrap().labels[0].lock().unwrap().inbox.push_back(Err(ClientError::Closed { code: 1000, reason: String::new() }));
        wait("idle", || svc.shared.lock().unwrap().status == Status::Idle);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn connection_test_reports_each_outcome() {
        let dir = tmp("conntest");
        let shared = Arc::new(Mutex::new(new_shared()));
        let usage = Arc::new(Mutex::new(UsageTracker::load(&dir)));
        let run_test = |net: N| -> Result<String, String> {
            test_connection("k".into(), shared.clone(), usage.clone(), egui::Context::default(), connector(net));
            assert!(shared.lock().unwrap().testing || shared.lock().unwrap().test_result.is_some());
            wait("test", || !shared.lock().unwrap().testing);
            shared.lock().unwrap().test_result.clone().unwrap()
        };
        // Refused at the handshake / closed before Begin.
        let n: N = Arc::new(Mutex::new(Net::default()));
        n.lock().unwrap().refuse_plain.push_back(ClientError::Auth("Bad key".into()));
        assert_eq!(run_test(n), Err("Bad key".into()));
        let n: N = Arc::new(Mutex::new(Net::default()));
        n.lock().unwrap().refuse_plain.push_back(ClientError::Closed { code: 1008, reason: "disabled".into() });
        assert!(run_test(n).unwrap_err().contains("disabled"));
        // Begin then Termination: the key works, the time is billed.
        let n: N = Arc::new(Mutex::new(Net::default()));
        n.lock().unwrap().greet = vec![begin_msg(config::MODEL), ServerMsg::Termination { audio_duration_seconds: 0.5, session_duration_seconds: 1.0 }];
        assert!(run_test(n.clone()).unwrap().contains("the key works"));
        let w = n.lock().unwrap().plain[0].clone();
        let g = w.lock().unwrap();
        assert!(g.audio == 10 && g.terminated == 1 && g.closed);
        drop(g);
        // Server error, close before Begin, other trouble, and no answer at all.
        let n: N = Arc::new(Mutex::new(Net::default()));
        n.lock().unwrap().greet = vec![err(1008, "Insufficient funds")];
        assert!(run_test(n).unwrap_err().contains("balance"));
        let script = |r: Result<Vec<ServerMsg>, ClientError>| -> N {
            let n: N = Arc::new(Mutex::new(Net::default()));
            let n2 = n.clone();
            std::thread::spawn(move || {
                wait("open", || !n2.lock().unwrap().plain.is_empty());
                n2.lock().unwrap().plain[0].lock().unwrap().inbox.push_back(r);
            });
            n
        };
        assert!(run_test(script(Err(ClientError::Closed { code: 3005, reason: String::new() }))).unwrap_err().contains("server error"));
        assert!(run_test(script(Err(ClientError::Network("tls".into())))).unwrap_err().contains("tls"));
        assert!(run_test(Arc::new(Mutex::new(Net::default()))).unwrap_err().contains("No answer"));
        // A closed connection after Begin keeps the success.
        let n: N = Arc::new(Mutex::new(Net::default()));
        n.lock().unwrap().greet = vec![begin_msg(config::MODEL), err(1000, "")];
        let n2 = n.clone();
        std::thread::spawn(move || {
            wait("open", || !n2.lock().unwrap().plain.is_empty());
            n2.lock().unwrap().plain[0].lock().unwrap().inbox.push_back(Err(ClientError::Closed { code: 1000, reason: String::new() }));
        });
        assert!(run_test(n).is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn repaint_is_throttled() {
        let ctx = egui::Context::default();
        let mut last = Instant::now();
        repaint(&ctx, &mut last);
        let mut old = ago(Duration::from_millis(200));
        repaint(&ctx, &mut old);
        assert!(old.elapsed() < Duration::from_millis(100));
        // The real service starts idle and stops with the app.
        let dir = tmp("real");
        let svc = start(egui::Context::default(), dir.clone());
        assert!(!svc.shared.lock().unwrap().active());
        drop(svc);
        let _ = std::fs::remove_dir_all(dir);
    }
}
