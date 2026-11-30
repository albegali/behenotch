//! AssemblyAI Streaming v3 messages, as documented in the Streaming WebSocket API
//! reference (checked Nov 2026).

use super::config;
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Word {
    pub text: String,
    #[serde(default)]
    pub start: i64,
    #[serde(default)]
    pub end: i64,
    #[serde(default)]
    pub confidence: f64,
    #[serde(default)]
    pub word_is_final: bool,
    #[serde(default)]
    pub speaker: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Turn {
    pub turn_order: i64,
    #[serde(default)]
    pub turn_is_formatted: bool,
    #[serde(default)]
    pub end_of_turn: bool,
    #[serde(default)]
    pub transcript: String,
    #[serde(default)]
    pub utterance: String,
    #[serde(default)]
    pub language_code: Option<String>,
    #[serde(default)]
    pub language_confidence: Option<f64>,
    #[serde(default)]
    pub speaker_label: Option<String>,
    #[serde(default)]
    pub words: Vec<Word>,
}

impl Turn {
    /// The text to show: finalized words plus the ones still being decided.
    pub fn live_text(&self) -> String {
        if self.end_of_turn && !self.utterance.is_empty() {
            return self.utterance.clone();
        }
        let from_words = self.words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
        if from_words.trim().len() >= self.transcript.trim().len() {
            from_words
        } else {
            self.transcript.clone()
        }
    }

    pub fn is_final(&self) -> bool {
        self.end_of_turn && self.turn_is_formatted
    }

    pub fn start_ms(&self) -> i64 {
        self.words.first().map(|w| w.start).unwrap_or(0)
    }

    pub fn end_ms(&self) -> i64 {
        self.words.last().map(|w| w.end).unwrap_or(0)
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(tag = "type")]
pub enum ServerMsg {
    Begin {
        id: String,
        #[serde(default)]
        expires_at: i64,
        /// Echo of the settings the server applied (unknown parameters are ignored, not refused).
        #[serde(default)]
        configuration: Option<serde_json::Value>,
    },
    Turn(Turn),
    Termination {
        #[serde(default)]
        audio_duration_seconds: f64,
        #[serde(default)]
        session_duration_seconds: f64,
    },
    Error {
        #[serde(default)]
        error_code: i64,
        #[serde(default)]
        error: String,
    },
    #[serde(other)]
    Other,
}

pub fn parse(text: &str) -> Option<ServerMsg> {
    serde_json::from_str(text).ok()
}

/// The WebSocket URL with the session settings. Authentication goes in the
/// `Authorization` header, never in the URL. Speaker labels are only needed where several
/// people can be heard (the call audio, or everything mixed); the microphone is "Me".
pub fn url(speaker_labels: bool) -> String {
    format!(
        "wss://{}/v3/ws?speech_model={}&sample_rate={}&encoding=pcm_s16le&speaker_labels={}&language_detection=true",
        config::HOST,
        config::MODEL,
        config::SAMPLE_RATE,
        speaker_labels
    )
}

pub const TERMINATE: &str = r#"{"type":"Terminate"}"#;

/// What went wrong, in words for the person, and whether trying again can help.
#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    pub message: String,
    pub retry: bool,
    pub auth: bool,
}

pub fn explain(code: i64, text: &str) -> Problem {
    let t = text.to_lowercase();
    let p = |m: &str, retry: bool, auth: bool| Problem { message: m.to_string(), retry, auth };
    match code {
        1008 if t.contains("too many") => p("AssemblyAI is limiting new sessions right now; trying again shortly.", true, false),
        1008 if t.contains("insufficient funds") => p("Your AssemblyAI balance is too low. Add funds to your account.", false, true),
        1008 if t.contains("disabled") => p("This AssemblyAI API key is disabled.", false, true),
        1008 if t.contains("expired") => p("The AssemblyAI sign-in expired. Start again.", false, true),
        1008 => p("AssemblyAI didn't accept the API key. Check it in Settings › Transcription.", false, true),
        3008 => p("The session reached AssemblyAI's 3-hour limit.", true, false),
        3007 => p("Audio was sent in an unexpected size or pace.", true, false),
        3006 => p("AssemblyAI ended the session (unexpected message or inactivity).", true, false),
        3005 => p("AssemblyAI had a server error.", true, false),
        _ => p(if text.is_empty() { "The connection to AssemblyAI closed." } else { "The connection to AssemblyAI closed unexpectedly." }, true, false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_begin() {
        let m = parse(r#"{"type":"Begin","id":"abc-123","expires_at":1795709223,"configuration":{"model":"assemblyai-stt-3-7-realtime"}}"#).unwrap();
        let ServerMsg::Begin { id, expires_at, configuration } = m else { panic!() };
        assert_eq!((id.as_str(), expires_at), ("abc-123", 1795709223));
        assert_eq!(configuration.unwrap()["model"], "assemblyai-stt-3-7-realtime");
    }

    #[test]
    fn decodes_partial_turn() {
        let m = parse(
            r#"{"type":"Turn","turn_order":2,"turn_is_formatted":false,"end_of_turn":false,"transcript":"ciao a","end_of_turn_confidence":0.1,
               "words":[{"text":"ciao","start":100,"end":300,"confidence":0.9,"word_is_final":true},
                        {"text":"a","start":310,"end":350,"confidence":0.8,"word_is_final":true},
                        {"text":"tutti","start":360,"end":600,"confidence":0.5,"word_is_final":false}]}"#,
        )
        .unwrap();
        let ServerMsg::Turn(t) = m else { panic!() };
        assert!(!t.is_final());
        assert_eq!(t.live_text(), "ciao a tutti");
        assert_eq!(t.start_ms(), 100);
        assert_eq!(t.end_ms(), 600);
    }

    #[test]
    fn decodes_final_turn() {
        let m = parse(
            r#"{"type":"Turn","turn_order":2,"turn_is_formatted":true,"end_of_turn":true,"transcript":"Ciao a tutti.","utterance":"Ciao a tutti.",
               "language_code":"it","language_confidence":0.93,"speaker_label":"A","speaker_confidence":0.97,"end_of_turn_confidence":1,
               "words":[{"text":"Ciao","start":100,"end":300,"confidence":0.9,"word_is_final":true,"speaker":"A"}]}"#,
        )
        .unwrap();
        let ServerMsg::Turn(t) = m else { panic!() };
        assert!(t.is_final());
        assert_eq!(t.live_text(), "Ciao a tutti.");
        assert_eq!(t.language_code.as_deref(), Some("it"));
        assert_eq!(t.speaker_label.as_deref(), Some("A"));
    }

    #[test]
    fn decodes_termination_and_errors() {
        assert_eq!(
            parse(r#"{"type":"Termination","audio_duration_seconds":45,"session_duration_seconds":47}"#).unwrap(),
            ServerMsg::Termination { audio_duration_seconds: 45.0, session_duration_seconds: 47.0 }
        );
        let ServerMsg::Error { error_code, error } = parse(r#"{"type":"Error","error_code":1008,"error":"Unauthorized Connection: Invalid API key"}"#).unwrap() else { panic!() };
        let p = explain(error_code, &error);
        assert!(p.auth && !p.retry);
        assert!(explain(1008, "Unauthorized Connection: Too many concurrent sessions").retry);
        assert_eq!(parse(r#"{"type":"SpeechStarted"}"#).unwrap(), ServerMsg::Other);
    }

    #[test]
    fn every_problem_has_words() {
        let cases = [
            (1008, "Insufficient funds", false, true),
            (1008, "API key disabled", false, true),
            (1008, "token expired", false, true),
            (3008, "", true, false),
            (3007, "", true, false),
            (3006, "", true, false),
            (3005, "", true, false),
            (4000, "", true, false),
            (4000, "weird", true, false),
        ];
        let mut seen = std::collections::HashSet::new();
        for (code, text, retry, auth) in cases {
            let p = explain(code, text);
            assert_eq!((p.retry, p.auth), (retry, auth), "{code} {text}");
            seen.insert(p.message);
        }
        assert_eq!(seen.len(), cases.len(), "each case has its own message");
        // A partial whose transcript is longer than its words shows the transcript.
        let ServerMsg::Turn(t) = parse(r#"{"type":"Turn","turn_order":1,"transcript":"hello world","words":[{"text":"hello"}]}"#).unwrap() else { panic!() };
        assert_eq!((t.live_text().as_str(), t.start_ms(), t.end_ms()), ("hello world", 0, 0));
        assert!(parse("{").is_none());
    }

    #[test]
    fn url_is_eu_only() {
        let u = url(true);
        assert!(url(false).contains("speaker_labels=false"));
        assert!(u.starts_with("wss://streaming.eu.assemblyai.com/v3/ws?"));
        assert!(u.contains("speaker_labels=true") && u.contains("language_detection=true") && u.contains("sample_rate=16000"));
        assert!(!u.contains("token=") && !u.contains("api_key"));
    }
}
