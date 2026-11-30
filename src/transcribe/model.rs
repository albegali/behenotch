//! What the notch shows: finished turns, the turn still being spoken, speakers.

use super::config;
use super::protocol::Turn;
use std::collections::VecDeque;

#[derive(Debug, Clone, PartialEq)]
pub struct FinalTurn {
    /// (connection number, turn order) — turn order restarts on each connection.
    pub key: (u32, i64),
    pub turn_order: i64,
    pub speaker: String,
    pub language: Option<String>,
    pub language_confidence: Option<f64>,
    /// Milliseconds since the session began.
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    Turn(FinalTurn),
    /// Audio that couldn't be sent (network down longer than the buffer).
    Gap { at_ms: i64, lost_secs: f64 },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Partial {
    pub key: (u32, i64),
    pub speaker: Option<String>,
    pub text: String,
    pub start_ms: i64,
}

#[derive(Debug, Default, Clone)]
pub struct Transcript {
    pub entries: VecDeque<Entry>,
    pub partial: Option<Partial>,
    /// (label, shown name) in order of first appearance; the index picks the colour.
    pub speakers: Vec<(String, String)>,
    pub languages: Vec<String>,
}

pub fn hms(ms: i64) -> String {
    let s = (ms.max(0) / 1000) as i64;
    format!("{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

impl Transcript {
    fn note_speaker(&mut self, label: &str) {
        if !self.speakers.iter().any(|(l, _)| l == label) {
            let name = if label == "UNKNOWN" { "Speaker ?".to_string() } else { format!("Speaker {label}") };
            self.speakers.push((label.to_string(), name));
        }
    }

    pub fn speaker_name(&self, label: &str) -> String {
        self.speakers
            .iter()
            .find(|(l, _)| l == label)
            .map(|(_, n)| n.clone())
            .unwrap_or_else(|| if label == "UNKNOWN" { "Speaker ?".into() } else { format!("Speaker {label}") })
    }

    /// Stable colour slot for a speaker within the session.
    pub fn speaker_index(&self, label: &str) -> usize {
        self.speakers.iter().position(|(l, _)| l == label).unwrap_or(0)
    }

    /// Rename a speaker for this session; applies to every turn already shown.
    pub fn rename(&mut self, label: &str, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        self.note_speaker(label);
        if let Some(s) = self.speakers.iter_mut().find(|(l, _)| l == label) {
            s.1 = name.to_string();
        }
    }

    /// Take one Turn message. Returns the finished turn when this message ends it.
    pub fn apply(&mut self, conn: u32, offset_ms: i64, t: &Turn) -> Option<FinalTurn> {
        let key = (conn, t.turn_order);
        let text = t.live_text();
        if t.is_final() {
            if self.partial.as_ref().map(|p| p.key == key).unwrap_or(false) {
                self.partial = None;
            }
            if text.trim().is_empty() {
                return None;
            }
            let speaker = t.speaker_label.clone().unwrap_or_else(|| "UNKNOWN".into());
            self.note_speaker(&speaker);
            if let Some(l) = &t.language_code {
                if !self.languages.contains(l) {
                    self.languages.push(l.clone());
                }
            }
            let f = FinalTurn {
                key,
                turn_order: t.turn_order,
                speaker,
                language: t.language_code.clone(),
                language_confidence: t.language_confidence,
                start_ms: offset_ms + t.start_ms(),
                end_ms: offset_ms + t.end_ms(),
                text: text.trim().to_string(),
            };
            // The same turn may be repeated; keep the latest version.
            if let Some(Entry::Turn(prev)) = self.entries.iter_mut().rev().find(|e| matches!(e, Entry::Turn(x) if x.key == key)) {
                *prev = f.clone();
            } else {
                self.entries.push_back(Entry::Turn(f.clone()));
            }
            while self.entries.len() > config::MAX_TURNS_IN_MEMORY {
                self.entries.pop_front();
            }
            Some(f)
        } else {
            if text.trim().is_empty() {
                return None;
            }
            // Replace the in-progress text in place.
            self.partial = Some(Partial { key, speaker: t.speaker_label.clone(), text, start_ms: offset_ms + t.start_ms() });
            None
        }
    }

    pub fn add_gap(&mut self, at_ms: i64, lost_secs: f64) {
        self.entries.push_back(Entry::Gap { at_ms, lost_secs });
    }

    pub fn clear_view(&mut self) {
        self.entries.clear();
        self.partial = None;
    }

    /// The latest line, for the collapsed notch.
    pub fn last_line(&self) -> Option<String> {
        if let Some(p) = &self.partial {
            return Some(p.text.clone());
        }
        self.entries.iter().rev().find_map(|e| match e {
            Entry::Turn(t) => Some(t.text.clone()),
            _ => None,
        })
    }

    pub fn plain_text(&self) -> String {
        self.entries
            .iter()
            .map(|e| match e {
                Entry::Turn(t) => format!(
                    "[{}] [{}] {} — {}",
                    self.speaker_name(&t.speaker),
                    t.language.as_deref().unwrap_or("–").to_uppercase(),
                    hms(t.start_ms),
                    t.text
                ),
                Entry::Gap { at_ms, lost_secs } => format!("[{}] — audio gap, {:.0} s not transcribed —", hms(*at_ms), lost_secs),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn markdown(&self) -> String {
        self.entries
            .iter()
            .map(|e| match e {
                Entry::Turn(t) => format!(
                    "**{}** ({}, {}): {}",
                    self.speaker_name(&t.speaker),
                    t.language.as_deref().unwrap_or("–").to_uppercase(),
                    hms(t.start_ms),
                    t.text
                ),
                Entry::Gap { at_ms, lost_secs } => format!("_— audio gap at {}, {:.0} s not transcribed —_", hms(*at_ms), lost_secs),
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcribe::protocol::{parse, ServerMsg};

    fn turn(json: &str) -> Turn {
        match parse(json).unwrap() {
            ServerMsg::Turn(t) => t,
            _ => panic!(),
        }
    }

    #[test]
    fn partial_is_replaced_then_finalized() {
        let mut tr = Transcript::default();
        let p1 = turn(r#"{"type":"Turn","turn_order":0,"end_of_turn":false,"turn_is_formatted":false,"transcript":"","words":[{"text":"hello","start":0,"end":200,"confidence":0.9,"word_is_final":false}]}"#);
        assert!(tr.apply(0, 0, &p1).is_none());
        assert_eq!(tr.partial.as_ref().unwrap().text, "hello");
        let p2 = turn(r#"{"type":"Turn","turn_order":0,"end_of_turn":false,"turn_is_formatted":false,"transcript":"hello","words":[{"text":"hello","start":0,"end":200,"confidence":0.9,"word_is_final":true},{"text":"there","start":210,"end":400,"confidence":0.9,"word_is_final":false}]}"#);
        tr.apply(0, 0, &p2);
        assert_eq!(tr.partial.as_ref().unwrap().text, "hello there");
        assert!(tr.entries.is_empty());
        let f = turn(r#"{"type":"Turn","turn_order":0,"end_of_turn":true,"turn_is_formatted":true,"transcript":"Hello there.","utterance":"Hello there.","language_code":"en","language_confidence":0.4,"speaker_label":"B","words":[{"text":"Hello","start":0,"end":200,"confidence":0.9,"word_is_final":true},{"text":"there.","start":210,"end":400,"confidence":0.9,"word_is_final":true}]}"#);
        let done = tr.apply(1, 5_000, &f).unwrap();
        assert!(tr.partial.is_some(), "partial of another connection stays");
        assert_eq!(done.start_ms, 5_000);
        assert_eq!(done.end_ms, 5_400);
        assert_eq!(done.speaker, "B");
        let done2 = tr.apply(0, 0, &f).unwrap();
        assert_eq!(done2.key, (0, 0));
        assert!(tr.partial.is_none());
        assert_eq!(tr.entries.len(), 2);
        assert_eq!(tr.languages, vec!["en".to_string()]);
    }

    #[test]
    fn speakers_keep_colour_and_rename_applies_backwards() {
        let mut tr = Transcript::default();
        for (i, s) in ["A", "B", "A", "C"].iter().enumerate() {
            let j = format!(r#"{{"type":"Turn","turn_order":{i},"end_of_turn":true,"turn_is_formatted":true,"transcript":"x","utterance":"x","speaker_label":"{s}","words":[]}}"#);
            tr.apply(0, 0, &turn(&j));
        }
        assert_eq!(tr.speaker_index("A"), 0);
        assert_eq!(tr.speaker_index("B"), 1);
        assert_eq!(tr.speaker_index("C"), 2);
        assert_eq!(tr.speaker_name("A"), "Speaker A");
        tr.rename("A", "Me");
        assert_eq!(tr.speaker_name("A"), "Me");
        assert!(tr.plain_text().lines().next().unwrap().starts_with("[Me]"));
        assert_eq!(tr.speaker_index("A"), 0, "renaming keeps the colour");
        tr.rename("A", "   ");
        assert_eq!(tr.speaker_name("A"), "Me");
    }

    #[test]
    fn time_format() {
        assert_eq!(hms(754_000), "00:12:34");
        assert_eq!(hms(3_600_000 + 61_000), "01:01:01");
    }
}
