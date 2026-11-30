//! Transcripts on this Mac only: `<data folder>/Transcripts/YYYY-MM-DD_HHmm_<shortid>.md`
//! and `.json` (format documented in README.md, "Transcript files"). Each finished turn is
//! appended to the Markdown file and the JSON file is rewritten atomically, so a crash
//! loses at most the turn in progress. Audio is only written when "Keep local audio" is on.

use super::config;
use super::model::{hms, FinalTurn};
use chrono::{DateTime, Local};
use serde_json::json;
use std::collections::HashMap;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub const FORMAT: &str = "behenotch-transcript/1";

pub struct TranscriptStore {
    pub md: PathBuf,
    pub json: PathBuf,
    pub wav: Option<PathBuf>,
    started: DateTime<Local>,
    event: Option<String>,
    turns: Vec<FinalTurn>,
    gaps: Vec<(i64, f64)>,
    session_ids: Vec<String>,
    names: HashMap<String, String>,
    languages: Vec<String>,
    wav_file: Option<std::fs::File>,
    wav_bytes: u32,
    finished: Option<(DateTime<Local>, f64)>,
}

pub fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join("Transcripts")
}

fn short_id() -> String {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0) as u64;
    format!("{:06x}", (n ^ (n >> 17) ^ std::process::id() as u64) & 0xff_ffff)
}

fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(tmp, path)
}

fn wav_header(data_len: u32) -> Vec<u8> {
    let sr = config::SAMPLE_RATE;
    let mut h = Vec::with_capacity(44);
    h.extend_from_slice(b"RIFF");
    h.extend_from_slice(&(36 + data_len).to_le_bytes());
    h.extend_from_slice(b"WAVEfmt ");
    h.extend_from_slice(&16u32.to_le_bytes());
    h.extend_from_slice(&1u16.to_le_bytes()); // PCM
    h.extend_from_slice(&1u16.to_le_bytes()); // mono
    h.extend_from_slice(&sr.to_le_bytes());
    h.extend_from_slice(&(sr * 2).to_le_bytes());
    h.extend_from_slice(&2u16.to_le_bytes());
    h.extend_from_slice(&16u16.to_le_bytes());
    h.extend_from_slice(b"data");
    h.extend_from_slice(&data_len.to_le_bytes());
    h
}

impl TranscriptStore {
    pub fn create(dir: &Path, event: Option<String>, keep_audio: bool) -> std::io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let started = Local::now();
        let base = format!("{}_{}", started.format("%Y-%m-%d_%H%M"), short_id());
        let wav = keep_audio.then(|| dir.join(format!("{base}.wav")));
        let wav_file = match &wav {
            Some(p) => {
                let mut f = std::fs::File::create(p)?;
                f.write_all(&wav_header(0))?;
                Some(f)
            }
            None => None,
        };
        let s = TranscriptStore {
            md: dir.join(format!("{base}.md")),
            json: dir.join(format!("{base}.json")),
            wav,
            started,
            event,
            turns: Vec::new(),
            gaps: Vec::new(),
            session_ids: Vec::new(),
            names: HashMap::new(),
            languages: Vec::new(),
            wav_file,
            wav_bytes: 0,
            finished: None,
        };
        s.rewrite()?;
        Ok(s)
    }

    fn name(&self, label: &str) -> String {
        self.names.get(label).cloned().unwrap_or_else(|| match label {
            super::model::ME => "Me".into(),
            "UNKNOWN" => "Speaker ?".into(),
            l => format!("Speaker {l}"),
        })
    }

    fn header(&self) -> String {
        let (duration, state) = match self.finished {
            Some((_, secs)) => (hms((secs * 1000.0) as i64), ""),
            None => (hms((Local::now() - self.started).num_milliseconds()), " (in progress)"),
        };
        let langs = if self.languages.is_empty() { "–".to_string() } else { self.languages.iter().map(|l| l.to_uppercase()).collect::<Vec<_>>().join(", ") };
        let mut h = format!(
            "# Meeting transcript\n\n- Date: {}\n- Duration: {duration}{state}\n- Languages detected: {langs}\n",
            self.started.format("%Y-%m-%d %H:%M")
        );
        if let Some(e) = &self.event {
            h.push_str(&format!("- Calendar event: {e}\n"));
        }
        h.push_str(&format!("- Transcribed by AssemblyAI ({}, EU)\n\n---\n\n", config::MODEL));
        h
    }

    fn turn_line(&self, t: &FinalTurn) -> String {
        format!("**{}** ({}, {}): {}\n\n", self.name(&t.speaker), t.language.as_deref().unwrap_or("–").to_uppercase(), hms(t.start_ms), t.text)
    }

    fn markdown(&self) -> String {
        let mut out = self.header();
        let mut gaps = self.gaps.iter().peekable();
        for t in &self.turns {
            while let Some((at, lost)) = gaps.peek() {
                if *at <= t.start_ms {
                    out.push_str(&format!("_— audio gap at {}, {:.0} s not transcribed —_\n\n", hms(*at), lost));
                    gaps.next();
                } else {
                    break;
                }
            }
            out.push_str(&self.turn_line(t));
        }
        for (at, lost) in gaps {
            out.push_str(&format!("_— audio gap at {}, {:.0} s not transcribed —_\n\n", hms(*at), lost));
        }
        out
    }

    fn json_value(&self) -> serde_json::Value {
        let ended = self.finished.map(|(t, _)| t.to_rfc3339());
        let duration = self.finished.map(|(_, s)| s);
        json!({
            "format": FORMAT,
            "session": {
                "started_at": self.started.to_rfc3339(),
                "ended_at": ended,
                "duration_seconds": duration,
                "provider": "AssemblyAI",
                "endpoint": config::HOST,
                "model": config::MODEL,
                "provider_session_ids": self.session_ids,
                "languages": self.languages,
                "calendar_event": self.event,
                "speakers": self.names,
            },
            "turns": self.turns.iter().map(|t| json!({
                "turn_order": t.turn_order,
                "connection": t.key.0,
                "source": t.source.as_str(),
                "speaker": t.speaker,
                "speaker_name": self.name(&t.speaker),
                "language_code": t.language,
                "language_confidence": t.language_confidence,
                "start_ms": t.start_ms,
                "end_ms": t.end_ms,
                "text": t.text,
            })).collect::<Vec<_>>(),
            "gaps": self.gaps.iter().map(|(at, lost)| json!({"at_ms": at, "lost_seconds": lost})).collect::<Vec<_>>(),
        })
    }

    fn rewrite(&self) -> std::io::Result<()> {
        write_atomic(&self.md, &self.markdown())?;
        write_atomic(&self.json, &serde_json::to_string_pretty(&self.json_value()).unwrap_or_default())
    }

    pub fn append_turn(&mut self, t: FinalTurn) -> std::io::Result<()> {
        if let Some(l) = &t.language {
            if !self.languages.contains(l) {
                self.languages.push(l.clone());
            }
        }
        if let Some(prev) = self.turns.iter_mut().find(|x| x.key == t.key) {
            *prev = t;
            return self.rewrite();
        }
        let line = self.turn_line(&t);
        self.turns.push(t);
        let mut f = std::fs::OpenOptions::new().append(true).open(&self.md)?;
        f.write_all(line.as_bytes())?;
        write_atomic(&self.json, &serde_json::to_string_pretty(&self.json_value()).unwrap_or_default())
    }

    /// Drop a turn (an echo of the other side) from both files.
    pub fn remove_turn(&mut self, key: (u32, i64)) {
        let before = self.turns.len();
        self.turns.retain(|t| t.key != key);
        if self.turns.len() != before {
            let _ = self.rewrite();
        }
    }

    pub fn add_gap(&mut self, at_ms: i64, lost_secs: f64) {
        self.gaps.push((at_ms, lost_secs));
        let _ = self.rewrite();
    }

    pub fn add_session_id(&mut self, id: &str) {
        self.session_ids.push(id.to_string());
    }

    /// Rename a speaker in the files too (only for this session).
    pub fn rename(&mut self, label: &str, name: &str) {
        self.names.insert(label.to_string(), name.trim().to_string());
        let _ = self.rewrite();
    }

    pub fn write_audio(&mut self, pcm: &[u8]) {
        if let Some(f) = &mut self.wav_file {
            if f.write_all(pcm).is_ok() {
                self.wav_bytes = self.wav_bytes.saturating_add(pcm.len() as u32);
            }
        }
    }

    /// Copy the .md and .json to another folder (e.g. a synced notes vault), replacing the
    /// previous copy atomically so a sync never sees a half-written file.
    pub fn export_to(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        for src in [&self.md, &self.json] {
            let Some(name) = src.file_name() else { continue };
            let tmp = dir.join(format!(".{}.tmp", name.to_string_lossy()));
            std::fs::copy(src, &tmp)?;
            std::fs::rename(&tmp, dir.join(name))?;
        }
        Ok(())
    }

    /// Remove this session's files (nothing was recorded: the session never started).
    pub fn discard(self) {
        for p in [Some(&self.md), Some(&self.json), self.wav.as_ref()].into_iter().flatten() {
            let _ = std::fs::remove_file(p);
        }
    }

    pub fn finish(&mut self, duration_secs: f64) -> std::io::Result<()> {
        self.finished = Some((Local::now(), duration_secs));
        if let Some(f) = &mut self.wav_file {
            let _ = f.seek(SeekFrom::Start(0)).and_then(|_| f.write_all(&wav_header(self.wav_bytes)));
        }
        self.wav_file = None;
        self.rewrite()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(order: i64, speaker: &str, text: &str) -> FinalTurn {
        FinalTurn { key: (0, order), turn_order: order, source: crate::transcribe::model::Source::System, speaker: speaker.into(), language: Some("it".into()), language_confidence: Some(0.9), start_ms: order * 1000, end_ms: order * 1000 + 500, text: text.into() }
    }

    #[test]
    fn gaps_unknown_speakers_and_repeated_turns() {
        let dir = std::env::temp_dir().join(format!("bn-store-gaps-{}", std::process::id()));
        let mut s = TranscriptStore::create(&dir, None, false).unwrap();
        assert!(s.wav.is_none());
        s.add_gap(0, 5.0);
        let mut me = t(1, crate::transcribe::model::ME, "Io parlo.");
        me.language = None;
        s.append_turn(me.clone()).unwrap();
        s.append_turn(t(2, "UNKNOWN", "Chi parla?")).unwrap();
        // The same turn again replaces the earlier text.
        me.text = "Io parlo ancora.".into();
        s.append_turn(me).unwrap();
        s.add_gap(9_000, 2.6);
        s.add_session_id("sess-1");
        s.remove_turn((9, 9)); // unknown: nothing changes
        s.write_audio(&[1, 2]); // no audio file: ignored
        s.finish(3.0).unwrap();
        let md = std::fs::read_to_string(&s.md).unwrap();
        let gap0 = md.find("audio gap at 00:00:00, 5 s").unwrap();
        let mine = md.find("**Me** (–, 00:00:01): Io parlo ancora.").unwrap();
        let unknown = md.find("**Speaker ?** (IT, 00:00:02)").unwrap();
        let gap9 = md.find("audio gap at 00:00:09, 3 s").unwrap();
        assert!(gap0 < mine && mine < unknown && unknown < gap9);
        assert!(!md.contains("Calendar event") && !md.contains("Io parlo.\n"));
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&s.json).unwrap()).unwrap();
        assert_eq!(v["session"]["provider_session_ids"][0], "sess-1");
        assert_eq!(v["gaps"].as_array().unwrap().len(), 2);
        assert_eq!(v["session"]["duration_seconds"], 3.0);
        // A folder that can't be made, and an export that can't be written.
        let file = dir.join("not-a-dir");
        std::fs::write(&file, "x").unwrap();
        assert!(TranscriptStore::create(&file.join("sub"), None, false).is_err());
        assert!(s.export_to(&file.join("sub")).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn writes_incrementally_and_renames() {
        let dir = std::env::temp_dir().join(format!("bn-store-test-{}", std::process::id()));
        let mut s = TranscriptStore::create(&dir, Some("Weekly sync".into()), true).unwrap();
        s.append_turn(t(0, "A", "Ciao a tutti.")).unwrap();
        s.append_turn(t(1, "B", "Hello.")).unwrap();
        let md = std::fs::read_to_string(&s.md).unwrap();
        assert!(md.contains("**Speaker A** (IT, 00:00:00): Ciao a tutti."));
        assert!(md.contains("(in progress)"));
        let out = dir.join("export");
        s.export_to(&out).unwrap();
        assert!(out.join(s.md.file_name().unwrap()).exists() && out.join(s.json.file_name().unwrap()).exists());
        s.rename("A", "Me");
        s.write_audio(&[0u8; 3200]);
        s.finish(12.0).unwrap();
        let md = std::fs::read_to_string(&s.md).unwrap();
        assert!(md.contains("**Me** (IT, 00:00:00)") && md.contains("Duration: 00:00:12") && md.contains("Weekly sync"));
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&s.json).unwrap()).unwrap();
        assert_eq!(v["format"], FORMAT);
        assert_eq!(v["turns"].as_array().unwrap().len(), 2);
        assert_eq!(v["turns"][0]["speaker_name"], "Me");
        assert_eq!(v["session"]["endpoint"], "streaming.eu.assemblyai.com");
        assert_eq!(v["turns"][0]["source"], "system");
        s.append_turn(t(2, "A", "echo")).unwrap();
        s.remove_turn((0, 2));
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&s.json).unwrap()).unwrap();
        assert_eq!(v["turns"].as_array().unwrap().len(), 2);
        let wav = std::fs::read(s.wav.as_ref().unwrap()).unwrap();
        assert_eq!(wav.len(), 44 + 3200);
        assert_eq!(&wav[40..44], &3200u32.to_le_bytes());
        let _ = std::fs::remove_dir_all(dir);
    }
}
