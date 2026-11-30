//! Mixing microphone and system audio into one 16 kHz mono PCM16 stream, cut in 50 ms chunks.

use super::config;
use std::collections::VecDeque;
use std::ffi::c_int;
use std::sync::{Mutex, OnceLock};

/// Where audio comes from (real Mac capture, or a fake one in tests).
pub trait AudioInput: Send {
    /// mode: 0 microphone + system, 1 microphone only, 2 system only.
    /// `mic_uid` picks a microphone ("" = the system default); `aec` turns on echo cancellation.
    fn start(&mut self, mode: u8, mic_uid: &str, aec: bool) -> Result<String, String>;
    fn stop(&mut self);
    /// Restart one source (0 microphone, 1 system audio).
    fn restart(&mut self, _source: u8, _mic_uid: &str, _aec: bool) {}
    /// Milliseconds since a source last delivered audio (None when it isn't running).
    fn age_ms(&self, _source: u8) -> Option<f64> {
        None
    }
    fn echo_cancelling(&self) -> bool {
        false
    }
    /// Pop up to `n` samples of each source (microphone, system).
    fn pop(&mut self, n: usize) -> (Vec<f32>, Vec<f32>);
}

/// Each source keeps at most a few seconds; older audio is dropped so latency stays low.
const MAX_BACKLOG: usize = config::SAMPLE_RATE as usize * 3;

struct Rings {
    mic: Mutex<VecDeque<f32>>,
    sys: Mutex<VecDeque<f32>>,
}

fn rings() -> &'static Rings {
    static R: OnceLock<Rings> = OnceLock::new();
    R.get_or_init(|| Rings { mic: Mutex::new(VecDeque::new()), sys: Mutex::new(VecDeque::new()) })
}

extern "C" fn on_audio(source: c_int, samples: *const f32, count: c_int) {
    if samples.is_null() || count <= 0 {
        return;
    }
    let s = unsafe { std::slice::from_raw_parts(samples, count as usize) };
    let ring = if source == 0 { &rings().mic } else { &rings().sys };
    if let Ok(mut q) = ring.lock() {
        q.extend(s.iter().copied());
        while q.len() > MAX_BACKLOG {
            q.pop_front();
        }
    }
}

fn pop_ring(ring: &Mutex<VecDeque<f32>>, n: usize) -> Vec<f32> {
    let mut q = ring.lock().unwrap();
    let k = n.min(q.len());
    q.drain(..k).collect()
}

/// The Mac's microphone and system audio (native/audio.m).
pub struct MacAudio;

impl AudioInput for MacAudio {
    fn start(&mut self, mode: u8, mic_uid: &str, aec: bool) -> Result<String, String> {
        rings().mic.lock().unwrap().clear();
        rings().sys.lock().unwrap().clear();
        let ok = crate::mac::audio_start(mode as i32, on_audio, mic_uid, aec);
        let err = crate::mac::audio_errors();
        if !ok {
            return Err(if mode != 2 && crate::mac::mic_auth() == 2 {
                "Microphone access is off for BeheNotch. Turn it on in Privacy & Security › Microphone.".into()
            } else if mode == 2 && err & 4 != 0 {
                "Recording system audio needs macOS 14.2 or later.".into()
            } else if mode == 2 {
                "BeheNotch couldn't record system audio. Allow it in Privacy & Security › Screen & System Audio Recording.".into()
            } else {
                "No audio input could be started.".into()
            });
        }
        // Partial success: say what's missing, keep going.
        Ok(if err & 4 != 0 {
            "System audio needs macOS 14.2 or later — transcribing the microphone only.".into()
        } else if err & 2 != 0 {
            "System audio couldn't be recorded — transcribing the microphone only. Check Privacy & Security › Screen & System Audio Recording.".into()
        } else if err & 1 != 0 {
            "The microphone couldn't be started — transcribing system audio only.".into()
        } else {
            String::new()
        })
    }

    fn stop(&mut self) {
        crate::mac::audio_stop();
    }

    fn restart(&mut self, source: u8, mic_uid: &str, aec: bool) {
        crate::mac::audio_restart(source as i32, mic_uid, aec);
    }

    fn age_ms(&self, source: u8) -> Option<f64> {
        crate::mac::audio_age_ms(source as i32)
    }

    fn echo_cancelling(&self) -> bool {
        crate::mac::audio_aec_active()
    }

    fn pop(&mut self, n: usize) -> (Vec<f32>, Vec<f32>) {
        (pop_ring(&rings().mic, n), pop_ring(&rings().sys, n))
    }
}

/// How long `diagnose` records (a moment in unit tests).
#[cfg(not(test))]
const DIAGNOSE_FOR: std::time::Duration = std::time::Duration::from_secs(4);
#[cfg(test)]
const DIAGNOSE_FOR: std::time::Duration = std::time::Duration::from_millis(60);

/// Print what the Mac reports and record 4 s from both sides (metadata only: device names,
/// sample counts and levels). Used to find out why a side stays silent.
pub fn diagnose() {
    let inputs = crate::mac::audio_inputs();
    println!("input devices: {}", inputs.len());
    for d in &inputs {
        println!("  {}{} [{}] uid={}", if d.is_default { "* " } else { "  " }, d.name, d.transport, d.uid);
    }
    println!("microphone permission: {}", ["not asked", "restricted", "denied", "allowed"].get(crate::mac::mic_auth() as usize).unwrap_or(&"?"));
    let mut a = MacAudio;
    let aec = !std::env::args().any(|a| a == "--no-aec");
    match a.start(0, "", aec) {
        Ok(n) => println!("capture started{}", if n.is_empty() { String::new() } else { format!(": {n}") }),
        Err(e) => println!("capture failed: {e}"),
    }
    println!("echo cancellation active: {}", a.echo_cancelling());
    let (mut mic_n, mut sys_n, mut mic_peak, mut sys_peak) = (0usize, 0usize, 0f32, 0f32);
    // Something for the call-audio side to hear (not in unit tests).
    #[cfg(not(test))]
    let _ = std::process::Command::new("/usr/bin/afplay").args(["-v", "0.3", "/System/Library/Sounds/Submarine.aiff"]).spawn();
    let t = std::time::Instant::now();
    while t.elapsed() < DIAGNOSE_FOR {
        // Let the main run loop deliver Core Audio / AVFoundation work.
        crate::mac::run_loop_for(0.05);
        let (m, s) = a.pop(16_000);
        mic_n += m.len();
        sys_n += s.len();
        mic_peak = m.iter().fold(mic_peak, |p, x| p.max(x.abs()));
        sys_peak = s.iter().fold(sys_peak, |p, x| p.max(x.abs()));
    }
    println!("microphone: {mic_n} samples in 4 s (expected ~64000), peak {mic_peak:.3}, last audio {:?} ms ago", a.age_ms(0));
    println!("call audio: {sys_n} samples in 4 s (expected ~64000), peak {sys_peak:.3}, last audio {:?} ms ago", a.age_ms(1));
    println!("errors: {:#06b}", crate::mac::audio_errors());
    a.stop();
}

/// Sum both sources (gain 0.7 each) with a soft limiter, so loud overlaps don't clip.
pub fn mix(mic: &[f32], sys: &[f32], n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| {
            let x = 0.7 * mic.get(i).copied().unwrap_or(0.0) + 0.7 * sys.get(i).copied().unwrap_or(0.0);
            if x.abs() <= 0.8 {
                x
            } else {
                // Smoothly approach ±1.0 above 0.8.
                let s = x.signum();
                s * (0.8 + 0.2 * ((x.abs() - 0.8) / 0.2).tanh())
            }
        })
        .collect()
}

/// Float samples → 16-bit little-endian PCM bytes.
pub fn to_pcm16(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// Exactly `n` samples (padded with silence).
pub fn pad(s: &[f32], n: usize) -> Vec<f32> {
    let mut v: Vec<f32> = s.iter().take(n).copied().collect();
    v.resize(n, 0.0);
    v
}

/// Loudness 0..1 for the level meters (RMS, scaled so speech reaches the upper half).
pub fn level(s: &[f32]) -> f32 {
    if s.is_empty() {
        return 0.0;
    }
    let rms = (s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt();
    (rms * 6.0).min(1.0)
}

/// The 50 ms of each side, kept apart (Granola-style "me" and "them" channels).
pub struct Split {
    pub mic: Vec<f32>,
    pub sys: Vec<f32>,
}

pub fn next_split(input: &mut dyn AudioInput, mic_muted: bool) -> Split {
    let n = config::CHUNK_SAMPLES;
    let (mic, sys) = input.pop(n);
    let mic = if mic_muted { vec![0.0; n] } else { pad(&mic, n) };
    Split { mic, sys: pad(&sys, n) }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        mic: VecDeque<f32>,
        sys: VecDeque<f32>,
    }
    impl AudioInput for Fake {
        fn start(&mut self, _mode: u8, _mic_uid: &str, _aec: bool) -> Result<String, String> {
            Ok(String::new())
        }
        fn stop(&mut self) {}
        fn pop(&mut self, n: usize) -> (Vec<f32>, Vec<f32>) {
            let a = n.min(self.mic.len());
            let b = n.min(self.sys.len());
            (self.mic.drain(..a).collect(), self.sys.drain(..b).collect())
        }
    }

    #[test]
    fn chunks_are_50ms_pcm16_at_16khz() {
        assert_eq!(config::SAMPLE_RATE, 16_000);
        assert_eq!(config::CHUNK_SAMPLES, 800);
        let mut f = Fake { mic: (0..1000).map(|_| 0.5).collect(), sys: VecDeque::new() };
        // The mixed stream, as the service builds it: both sides, mixed, then PCM16.
        let mixed = |f: &mut Fake| {
            let s = next_split(f, false);
            to_pcm16(&mix(&s.mic, &s.sys, config::CHUNK_SAMPLES))
        };
        let c = mixed(&mut f);
        assert_eq!(c.len(), 1600);
        let first = i16::from_le_bytes([c[0], c[1]]);
        assert_eq!(first, (0.35f32 * 32767.0).round() as i16);
        // Only 200 samples were left: the rest of the chunk is silence, never shorter.
        let c2 = mixed(&mut f);
        assert_eq!(c2.len(), 1600);
        assert_eq!(i16::from_le_bytes([c2[1598], c2[1599]]), 0);
    }

    #[test]
    fn split_keeps_sides_apart_and_mute_silences_the_mic() {
        let mut f = Fake { mic: (0..800).map(|_| 0.5).collect(), sys: (0..400).map(|_| -0.25).collect() };
        let s = next_split(&mut f, false);
        assert_eq!((s.mic.len(), s.sys.len()), (800, 800));
        assert_eq!(s.mic[0], 0.5);
        assert_eq!(s.sys[0], -0.25);
        assert_eq!(s.sys[799], 0.0, "short system audio is padded with silence");
        assert_eq!(to_pcm16(&s.mic).len(), 1600);
        let mut g = Fake { mic: (0..800).map(|_| 0.5).collect(), sys: VecDeque::new() };
        assert!(next_split(&mut g, true).mic.iter().all(|x| *x == 0.0));
        assert!(level(&[0.5; 100]) > 0.9 && level(&[0.0; 100]) == 0.0);
    }

    #[test]
    fn mac_audio_explains_what_works() {
        use crate::mac::fake::{reset, serial, state, take_calls};
        let _g = serial();
        reset();
        let mut a = MacAudio;
        let notice = |err: i32| {
            state().audio_errors = err;
            MacAudio.start(0, "", true).unwrap()
        };
        assert_eq!(notice(0), "");
        assert!(notice(4).contains("14.2"));
        assert!(notice(2).contains("Screen & System Audio Recording"));
        assert!(notice(1).contains("system audio only"));
        state().audio_start_ok = false;
        let fail = |mode: u8, err: i32, mic: i32| {
            let mut f = state();
            f.audio_errors = err;
            f.mic_auth = mic;
            drop(f);
            MacAudio.start(mode, "uid", false).unwrap_err()
        };
        assert!(fail(0, 1, 2).contains("Microphone access is off"));
        assert!(fail(2, 4, 3).contains("macOS 14.2"));
        assert!(fail(2, 2, 2).contains("couldn't record system audio"));
        assert_eq!(fail(1, 1, 3), "No audio input could be started.");
        take_calls();
        a.restart(0, "usb", true);
        a.stop();
        assert_eq!(take_calls(), vec!["audio_restart 0 usb true".to_string(), "audio_stop".into()]);
        state().audio_age = [Some(12.0), None];
        state().aec_active = true;
        assert_eq!((a.age_ms(0), a.age_ms(1)), (Some(12.0), None));
        assert!(a.echo_cancelling());
        reset();
    }

    #[test]
    fn native_samples_land_in_their_ring() {
        use crate::mac::fake::{push_audio, reset, serial};
        let _g = serial();
        reset();
        let mut a = MacAudio;
        a.start(0, "", true).unwrap();
        push_audio(0, &[0.5; 100]);
        push_audio(1, &[0.25; 50]);
        // Nothing (null pointer or no samples) is ignored.
        on_audio(0, std::ptr::null(), 10);
        on_audio(1, [1.0f32].as_ptr(), 0);
        let (m, s) = a.pop(1000);
        assert_eq!((m.len(), s.len()), (100, 50));
        // Each side keeps at most 3 s: older audio is dropped.
        push_audio(0, &vec![0.1; MAX_BACKLOG + 500]);
        assert_eq!(a.pop(usize::MAX).0.len(), MAX_BACKLOG);
        // A new start forgets old audio.
        push_audio(1, &[0.3; 10]);
        a.start(2, "", false).unwrap();
        assert!(a.pop(100).1.is_empty());
        reset();
    }

    #[test]
    fn diagnose_prints_without_failing() {
        use crate::mac::fake::{reset, serial, state};
        let _g = serial();
        reset();
        state().inputs_json = Some(r#"[{"uid":"a","name":"MacBook Mic","transport":"builtin","default":true},{"uid":"b","name":"AirPods","transport":"bluetooth"}]"#.into());
        state().audio_errors = 2;
        diagnose();
        state().audio_start_ok = false;
        state().mic_auth = 9;
        diagnose();
        reset();
    }

    #[test]
    fn helpers_at_the_edges() {
        assert_eq!(pad(&[1.0, 2.0, 3.0], 2), vec![1.0, 2.0]);
        assert_eq!(pad(&[], 3), vec![0.0; 3]);
        assert_eq!(level(&[]), 0.0);
        assert!((level(&[0.05; 10]) - 0.3).abs() < 1e-6);
        let m = mix(&[-1.0; 4], &[-1.0; 2], 4);
        assert!(m[0] < -0.8 && m[0] >= -1.0, "loud negatives are limited too");
        assert!((m[3] + 0.7).abs() < 1e-6, "a shorter side counts as silence");
        assert!(to_pcm16(&[]).is_empty());
    }

    #[test]
    fn mixing_never_clips() {
        let loud = vec![1.0f32; 10];
        let m = mix(&loud, &loud, 10);
        assert!(m.iter().all(|x| x.abs() <= 1.0 && *x > 0.8));
        let pcm = to_pcm16(&[1.5, -1.5, 0.0]);
        assert_eq!(i16::from_le_bytes([pcm[0], pcm[1]]), 32767);
        assert_eq!(i16::from_le_bytes([pcm[2], pcm[3]]), -32767);
    }
}
