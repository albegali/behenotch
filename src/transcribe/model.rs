//! What the notch shows: finished turns from both sides of the call, the turns still being
//! spoken, and the speakers. The microphone side is always "Me"; the call side carries the
//! provider's speaker labels (A, B…). Turns from both sides are kept in time order.

use super::config;
use super::protocol::Turn;
use std::collections::VecDeque;

/// Where a turn was heard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Microphone and call audio mixed into one stream.
    Mixed,
    /// This Mac's microphone: the person using BeheNotch.
    Mic,
    /// The call audio playing on this Mac: the other participants.
    System,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Mixed => "mixed",
            Source::Mic => "microphone",
            Source::System => "system",
        }
    }
}

/// Speaker label used for every microphone turn.
pub const ME: &str = "ME";

#[derive(Debug, Clone, PartialEq)]
pub struct FinalTurn {
    /// (connection number, turn order) — turn order restarts on each connection.
    pub key: (u32, i64),
    pub turn_order: i64,
    pub source: Source,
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

impl Entry {
    fn at(&self) -> i64 {
        match self {
            Entry::Turn(t) => t.start_ms,
            Entry::Gap { at_ms, .. } => *at_ms,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Partial {
    pub key: (u32, i64),
    pub source: Source,
    pub speaker: Option<String>,
    pub text: String,
    pub start_ms: i64,
}

#[derive(Debug, Default, Clone)]
pub struct Transcript {
    pub entries: VecDeque<Entry>,
    /// Turns still being spoken (at most one per side), oldest first.
    pub partials: Vec<Partial>,
    /// (label, shown name) in order of first appearance; the index picks the colour.
    pub speakers: Vec<(String, String)>,
    pub languages: Vec<String>,
}

pub fn hms(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    format!("{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

fn default_name(label: &str) -> String {
    match label {
        ME => "Me".into(),
        "UNKNOWN" => "Speaker ?".into(),
        l => format!("Speaker {l}"),
    }
}

fn words(s: &str) -> Vec<String> {
    s.split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase())
        .filter(|w| !w.is_empty())
        .collect()
}

/// Two turns say the same thing: the microphone picked up the call from the speakers.
pub fn same_words(a: &str, b: &str) -> bool {
    let (wa, wb) = (words(a), words(b));
    if wa.len() < 3 || wb.len() < 3 {
        return false;
    }
    let sa: std::collections::HashSet<&String> = wa.iter().collect();
    let sb: std::collections::HashSet<&String> = wb.iter().collect();
    let inter = sa.intersection(&sb).count() as f64;
    let union = sa.union(&sb).count() as f64;
    inter / union >= 0.6
}

/// How far apart (ms) an echo and the original can be.
pub const ECHO_WINDOW_MS: i64 = 8_000;

impl Transcript {
    fn note_speaker(&mut self, label: &str) {
        if !self.speakers.iter().any(|(l, _)| l == label) {
            self.speakers.push((label.to_string(), default_name(label)));
        }
    }

    pub fn speaker_name(&self, label: &str) -> String {
        self.speakers.iter().find(|(l, _)| l == label).map(|(_, n)| n.clone()).unwrap_or_else(|| default_name(label))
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

    fn insert_sorted(&mut self, e: Entry) {
        let at = e.at();
        let pos = self.entries.iter().rposition(|x| x.at() <= at).map(|i| i + 1).unwrap_or(0);
        self.entries.insert(pos, e);
        while self.entries.len() > config::MAX_TURNS_IN_MEMORY {
            self.entries.pop_front();
        }
    }

    /// Take one Turn message from a side. Returns the finished turn when this message ends it.
    pub fn apply(&mut self, conn: u32, offset_ms: i64, t: &Turn, source: Source) -> Option<FinalTurn> {
        let key = (conn, t.turn_order);
        let text = t.live_text();
        let speaker = if source == Source::Mic { Some(ME.to_string()) } else { t.speaker_label.clone() };
        if t.is_final() {
            self.partials.retain(|p| p.key != key);
            if text.trim().is_empty() {
                return None;
            }
            let speaker = speaker.unwrap_or_else(|| "UNKNOWN".into());
            self.note_speaker(&speaker);
            if let Some(l) = &t.language_code {
                if !self.languages.contains(l) {
                    self.languages.push(l.clone());
                }
            }
            let f = FinalTurn {
                key,
                turn_order: t.turn_order,
                source,
                speaker,
                language: t.language_code.clone(),
                language_confidence: t.language_confidence,
                start_ms: offset_ms + t.start_ms(),
                end_ms: offset_ms + t.end_ms(),
                text: text.trim().to_string(),
            };
            // The same turn may be repeated; keep the latest version.
            if let Some(Entry::Turn(prev)) = self.entries.iter_mut().find(|e| matches!(e, Entry::Turn(x) if x.key == key)) {
                *prev = f.clone();
            } else {
                self.insert_sorted(Entry::Turn(f.clone()));
            }
            Some(f)
        } else {
            if text.trim().is_empty() {
                return None;
            }
            // Replace the in-progress text of this turn in place.
            let p = Partial { key, source, speaker, text, start_ms: offset_ms + t.start_ms() };
            if let Some(x) = self.partials.iter_mut().find(|x| x.key == key) {
                *x = p;
            } else {
                self.partials.retain(|x| x.source != source);
                self.partials.push(p);
                self.partials.sort_by_key(|x| x.start_ms);
            }
            None
        }
    }

    /// A finished turn on the other side that says the same thing at about the same time.
    pub fn echo_of(&self, t: &FinalTurn, other: Source) -> Option<(u32, i64)> {
        self.entries.iter().rev().take(40).find_map(|e| match e {
            Entry::Turn(x) if x.source == other && (x.start_ms - t.start_ms).abs() <= ECHO_WINDOW_MS && same_words(&x.text, &t.text) => Some(x.key),
            _ => None,
        })
    }

    pub fn remove(&mut self, key: (u32, i64)) {
        self.entries.retain(|e| !matches!(e, Entry::Turn(x) if x.key == key));
    }

    pub fn add_gap(&mut self, at_ms: i64, lost_secs: f64) {
        self.insert_sorted(Entry::Gap { at_ms, lost_secs });
    }

    pub fn clear_view(&mut self) {
        self.entries.clear();
        self.partials.clear();
    }

    /// The latest line, for the collapsed notch.
    pub fn last_line(&self) -> Option<String> {
        if let Some(p) = self.partials.last() {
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

    fn fin(order: i64, speaker: &str, start: i64, text: &str) -> Turn {
        turn(&format!(
            r#"{{"type":"Turn","turn_order":{order},"end_of_turn":true,"turn_is_formatted":true,"transcript":"{text}","utterance":"{text}","speaker_label":"{speaker}","words":[{{"text":"x","start":{start},"end":{e},"confidence":1,"word_is_final":true}}]}}"#,
            e = start + 500
        ))
    }

    #[test]
    fn partial_is_replaced_then_finalized() {
        let mut tr = Transcript::default();
        let p1 = turn(r#"{"type":"Turn","turn_order":0,"end_of_turn":false,"turn_is_formatted":false,"transcript":"","words":[{"text":"hello","start":0,"end":200,"confidence":0.9,"word_is_final":false}]}"#);
        assert!(tr.apply(0, 0, &p1, Source::System).is_none());
        assert_eq!(tr.partials[0].text, "hello");
        let p2 = turn(r#"{"type":"Turn","turn_order":0,"end_of_turn":false,"turn_is_formatted":false,"transcript":"hello","words":[{"text":"hello","start":0,"end":200,"confidence":0.9,"word_is_final":true},{"text":"there","start":210,"end":400,"confidence":0.9,"word_is_final":false}]}"#);
        tr.apply(0, 0, &p2, Source::System);
        assert_eq!(tr.partials.len(), 1);
        assert_eq!(tr.partials[0].text, "hello there");
        assert!(tr.entries.is_empty());
        let f = turn(r#"{"type":"Turn","turn_order":0,"end_of_turn":true,"turn_is_formatted":true,"transcript":"Hello there.","utterance":"Hello there.","language_code":"en","language_confidence":0.4,"speaker_label":"B","words":[{"text":"Hello","start":0,"end":200,"confidence":0.9,"word_is_final":true},{"text":"there.","start":210,"end":400,"confidence":0.9,"word_is_final":true}]}"#);
        let done = tr.apply(1, 5_000, &f, Source::System).unwrap();
        assert_eq!(tr.partials.len(), 1, "partial of another connection stays");
        assert_eq!((done.start_ms, done.end_ms, done.speaker.as_str()), (5_000, 5_400, "B"));
        let done2 = tr.apply(0, 0, &f, Source::System).unwrap();
        assert_eq!(done2.key, (0, 0));
        assert!(tr.partials.is_empty());
        assert_eq!(tr.entries.len(), 2);
        assert_eq!(tr.languages, vec!["en".to_string()]);
    }

    #[test]
    fn microphone_is_me_and_sides_stay_in_time_order() {
        let mut tr = Transcript::default();
        tr.apply(10, 0, &fin(0, "A", 4_000, "the others speak first"), Source::System);
        let me = tr.apply(20, 0, &fin(0, "B", 2_000, "but I started earlier"), Source::Mic).unwrap();
        assert_eq!(me.speaker, ME, "the provider's label is ignored on the microphone side");
        assert_eq!(tr.speaker_name(ME), "Me");
        let order: Vec<i64> = tr.entries.iter().map(|e| e.at()).collect();
        assert_eq!(order, vec![2_000, 4_000]);
        // One partial per side at a time.
        let p = |src| turn(&format!(r#"{{"type":"Turn","turn_order":{},"end_of_turn":false,"turn_is_formatted":false,"transcript":"abc","words":[]}}"#, if src == Source::Mic { 5 } else { 6 }));
        tr.apply(20, 0, &p(Source::Mic), Source::Mic);
        tr.apply(10, 0, &p(Source::System), Source::System);
        assert_eq!(tr.partials.len(), 2);
    }

    #[test]
    fn echo_on_the_microphone_is_recognised() {
        let mut tr = Transcript::default();
        let them = tr.apply(1, 0, &fin(0, "A", 10_000, "we shipped the pilot on Monday morning"), Source::System).unwrap();
        let echo = tr.apply(2, 0, &fin(0, "A", 10_600, "We shipped the pilot on Monday morning."), Source::Mic).unwrap();
        assert_eq!(tr.echo_of(&echo, Source::System), Some(them.key));
        let mine = tr.apply(2, 0, &fin(1, "A", 11_000, "great news, thanks everyone"), Source::Mic).unwrap();
        assert_eq!(tr.echo_of(&mine, Source::System), None);
        tr.remove(echo.key);
        assert_eq!(tr.entries.len(), 2);
        assert!(!same_words("ok", "ok"), "too short to judge");
    }

    #[test]
    fn speakers_keep_colour_and_rename_applies_backwards() {
        let mut tr = Transcript::default();
        for (i, s) in ["A", "B", "A", "C"].iter().enumerate() {
            tr.apply(0, 0, &fin(i as i64, s, i as i64 * 1000, "x"), Source::System);
        }
        assert_eq!((tr.speaker_index("A"), tr.speaker_index("B"), tr.speaker_index("C")), (0, 1, 2));
        assert_eq!(tr.speaker_name("A"), "Speaker A");
        tr.rename("A", "Giulia");
        assert_eq!(tr.speaker_name("A"), "Giulia");
        assert!(tr.plain_text().lines().next().unwrap().starts_with("[Giulia]"));
        assert_eq!(tr.speaker_index("A"), 0, "renaming keeps the colour");
        tr.rename("A", "   ");
        assert_eq!(tr.speaker_name("A"), "Giulia");
    }

    #[test]
    fn views_of_the_transcript() {
        let mut tr = Transcript::default();
        assert_eq!(tr.last_line(), None);
        assert_eq!(tr.markdown(), "");
        // A final turn without a speaker label is "Speaker ?"; an empty final turn is dropped.
        let no_label = turn(r#"{"type":"Turn","turn_order":0,"end_of_turn":true,"turn_is_formatted":true,"transcript":"Hi all.","utterance":"Hi all.","words":[{"text":"Hi","start":1000,"end":1200}]}"#);
        let f = tr.apply(0, 0, &no_label, Source::Mixed).unwrap();
        assert_eq!(tr.speaker_name(&f.speaker), "Speaker ?");
        let empty = turn(r#"{"type":"Turn","turn_order":1,"end_of_turn":true,"turn_is_formatted":true,"transcript":"","words":[]}"#);
        assert!(tr.apply(0, 0, &empty, Source::Mixed).is_none());
        let blank_partial = turn(r#"{"type":"Turn","turn_order":2,"end_of_turn":false,"transcript":" ","words":[]}"#);
        assert!(tr.apply(0, 0, &blank_partial, Source::Mixed).is_none());
        assert_eq!(tr.last_line().as_deref(), Some("Hi all."));
        // The same final turn again replaces the earlier version.
        let again = turn(r#"{"type":"Turn","turn_order":0,"end_of_turn":true,"turn_is_formatted":true,"transcript":"Hi all!","utterance":"Hi all!","words":[{"text":"Hi","start":1000,"end":1200}]}"#);
        tr.apply(0, 0, &again, Source::Mixed);
        assert_eq!(tr.entries.len(), 1);
        tr.add_gap(500, 12.4);
        assert!(matches!(tr.entries[0], Entry::Gap { at_ms: 500, .. }), "gaps are kept in time order");
        assert_eq!(tr.last_line().as_deref(), Some("Hi all!"));
        let partial = turn(r#"{"type":"Turn","turn_order":3,"end_of_turn":false,"transcript":"and then","words":[]}"#);
        tr.apply(0, 0, &partial, Source::Mixed);
        assert_eq!(tr.last_line().as_deref(), Some("and then"));
        assert_eq!(tr.plain_text(), "[00:00:00] — audio gap, 12 s not transcribed —\n[Speaker ?] [–] 00:00:01 — Hi all!");
        assert_eq!(tr.markdown(), "_— audio gap at 00:00:00, 12 s not transcribed —_\n\n**Speaker ?** (–, 00:00:01): Hi all!");
        // Renaming someone not heard yet adds them.
        tr.rename("C", "Marco");
        assert_eq!(tr.speaker_index("C"), 1);
        assert_eq!(tr.speaker_index("Z"), 0);
        tr.clear_view();
        assert!(tr.entries.is_empty() && tr.partials.is_empty());
        assert_eq!(tr.speaker_name("C"), "Marco", "names stay after clearing the view");
        assert_eq!((Source::Mixed.as_str(), Source::Mic.as_str()), ("mixed", "microphone"));
    }

    #[test]
    fn only_the_latest_turns_stay_in_memory() {
        let mut tr = Transcript::default();
        for i in 0..(config::MAX_TURNS_IN_MEMORY as i64 + 5) {
            tr.apply(0, 0, &fin(i, "A", i * 10, "x"), Source::System);
        }
        assert_eq!(tr.entries.len(), config::MAX_TURNS_IN_MEMORY);
        assert!(matches!(&tr.entries[0], Entry::Turn(t) if t.turn_order == 5));
    }

    #[test]
    fn time_format() {
        assert_eq!(hms(754_000), "00:12:34");
        assert_eq!(hms(3_600_000 + 61_000), "01:01:01");
    }
}
