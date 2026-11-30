//! Mixing microphone and system audio into one 16 kHz mono PCM16 stream, cut in 50 ms chunks.

use super::config;
use std::collections::VecDeque;
use std::ffi::c_int;
use std::sync::{Mutex, OnceLock};

/// Where audio comes from (real Mac capture, or a fake one in tests).
pub trait AudioInput: Send {
    /// mode: 0 microphone + system, 1 microphone only, 2 system only.
    fn start(&mut self, mode: u8) -> Result<String, String>;
    fn stop(&mut self);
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
    fn start(&mut self, mode: u8) -> Result<String, String> {
        rings().mic.lock().unwrap().clear();
        rings().sys.lock().unwrap().clear();
        let ok = crate::mac::audio_start(mode as i32, on_audio);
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

    fn pop(&mut self, n: usize) -> (Vec<f32>, Vec<f32>) {
        (pop_ring(&rings().mic, n), pop_ring(&rings().sys, n))
    }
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

/// One 50 ms chunk ready to send: 800 samples → 1600 bytes.
pub fn next_chunk(input: &mut dyn AudioInput) -> Vec<u8> {
    let n = config::CHUNK_SAMPLES;
    let (mic, sys) = input.pop(n);
    to_pcm16(&mix(&mic, &sys, n))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        mic: VecDeque<f32>,
        sys: VecDeque<f32>,
    }
    impl AudioInput for Fake {
        fn start(&mut self, _mode: u8) -> Result<String, String> {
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
        let c = next_chunk(&mut f);
        assert_eq!(c.len(), 1600);
        let first = i16::from_le_bytes([c[0], c[1]]);
        assert_eq!(first, (0.35f32 * 32767.0).round() as i16);
        // Only 200 samples were left: the rest of the chunk is silence, never shorter.
        let c2 = next_chunk(&mut f);
        assert_eq!(c2.len(), 1600);
        assert_eq!(i16::from_le_bytes([c2[1598], c2[1599]]), 0);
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
