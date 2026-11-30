//! The WebSocket to AssemblyAI (EU host only). The API key goes in the `Authorization`
//! header of the handshake; it never appears in the URL or in logs.

use super::protocol::{self, ServerMsg};
use std::net::TcpStream;
use std::time::Duration;
use tungstenite::client::IntoClientRequest;
use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

#[derive(Debug, Clone, PartialEq)]
pub enum ClientError {
    /// The server closed the connection (close code and reason).
    Closed { code: i64, reason: String },
    /// The key was refused at the handshake.
    Auth(String),
    /// Network trouble (no connection, DNS, TLS…).
    Network(String),
}

/// What the service needs from a streaming connection (a fake one is used in tests).
pub trait StreamClient: Send {
    fn send_audio(&mut self, pcm: &[u8]) -> Result<(), ClientError>;
    fn send_terminate(&mut self) -> Result<(), ClientError>;
    /// Messages received since the last call; never blocks for more than a few ms.
    fn poll(&mut self) -> Result<Vec<ServerMsg>, ClientError>;
    fn close(&mut self);
}

pub struct AssemblyAI {
    ws: WebSocket<MaybeTlsStream<TcpStream>>,
}

fn set_timeouts(ws: &mut WebSocket<MaybeTlsStream<TcpStream>>) {
    let t = Some(Duration::from_millis(5));
    match ws.get_mut() {
        MaybeTlsStream::Plain(s) => {
            let _ = s.set_read_timeout(t);
        }
        MaybeTlsStream::NativeTls(s) => {
            let _ = s.get_mut().set_read_timeout(t);
        }
        _ => {}
    }
}

/// Open a session on the EU endpoint (`url` from `protocol::url`).
pub fn connect(api_key: &str, url: &str) -> Result<AssemblyAI, ClientError> {
    if !url.starts_with(&format!("wss://{}/", super::config::HOST)) {
        return Err(ClientError::Network("Only the EU endpoint is allowed.".into()));
    }
    let mut req = url.into_client_request().map_err(|e| ClientError::Network(e.to_string()))?;
    let value = api_key.trim().parse().map_err(|_| ClientError::Auth("The API key contains characters that aren't allowed.".into()))?;
    req.headers_mut().insert("Authorization", value);
    open(req)
}

/// The handshake, with its errors in words for the person.
fn open(req: tungstenite::handshake::client::Request) -> Result<AssemblyAI, ClientError> {
    match tungstenite::connect(req) {
        Ok((mut ws, _resp)) => {
            set_timeouts(&mut ws);
            Ok(AssemblyAI { ws })
        }
        Err(tungstenite::Error::Http(resp)) => {
            let code = resp.status().as_u16();
            if code == 401 || code == 403 {
                Err(ClientError::Auth("AssemblyAI didn't accept the API key. Check it in Settings › Transcription.".into()))
            } else {
                Err(ClientError::Network(format!("AssemblyAI EU endpoint answered HTTP {code}.")))
            }
        }
        Err(e) => Err(ClientError::Network(format!("Can't reach AssemblyAI's EU endpoint ({}).", short(&e.to_string())))),
    }
}

fn short(s: &str) -> String {
    s.chars().take(80).collect()
}

fn net(e: tungstenite::Error) -> ClientError {
    match e {
        tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed => ClientError::Closed { code: 1006, reason: String::new() },
        other => ClientError::Network(short(&other.to_string())),
    }
}

impl StreamClient for AssemblyAI {
    fn send_audio(&mut self, pcm: &[u8]) -> Result<(), ClientError> {
        self.ws.send(Message::Binary(pcm.to_vec().into())).map_err(net)
    }

    fn send_terminate(&mut self) -> Result<(), ClientError> {
        self.ws.send(Message::Text(protocol::TERMINATE.into())).map_err(net)
    }

    fn poll(&mut self) -> Result<Vec<ServerMsg>, ClientError> {
        let mut out = Vec::new();
        for _ in 0..200 {
            match self.ws.read() {
                Ok(Message::Text(t)) => {
                    if let Some(m) = protocol::parse(t.as_str()) {
                        out.push(m);
                    }
                }
                Ok(Message::Close(frame)) => {
                    // The close is reported now: alone as Err(Closed), or after the messages that
                    // came before it as a final Error message with the close code.
                    let (code, reason) = frame.map(|f| (u16::from(f.code) as i64, f.reason.to_string())).unwrap_or((u16::from(CloseCode::Normal) as i64, String::new()));
                    if out.is_empty() {
                        return Err(ClientError::Closed { code, reason });
                    }
                    out.push(ServerMsg::Error { error_code: code, error: reason });
                    return Ok(out);
                }
                Ok(_) => {}
                Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => break,
                Err(e) => {
                    if out.is_empty() {
                        return Err(net(e));
                    }
                    break;
                }
            }
        }
        Ok(out)
    }

    fn close(&mut self) {
        let _ = self.ws.close(None);
        let _ = self.ws.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use tungstenite::protocol::CloseFrame;

    /// A local WebSocket server running `script` on the first connection.
    fn server(script: impl FnOnce(WebSocket<TcpStream>) + Send + 'static) -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            let ws = tungstenite::accept(s).unwrap();
            script(ws);
        });
        format!("ws://127.0.0.1:{port}/v3/ws")
    }

    fn client(url: &str) -> AssemblyAI {
        open(url.into_client_request().unwrap()).unwrap()
    }

    /// Poll until something arrives (or an error), at most ~2 s.
    fn poll_some(c: &mut AssemblyAI) -> Result<Vec<ServerMsg>, ClientError> {
        for _ in 0..400 {
            match c.poll() {
                Ok(v) if v.is_empty() => std::thread::sleep(Duration::from_millis(5)),
                other => return other,
            }
        }
        panic!("nothing arrived");
    }

    #[test]
    fn only_the_eu_endpoint_and_clean_keys() {
        assert_eq!(connect("k", "wss://streaming.assemblyai.com/v3/ws").err(), Some(ClientError::Network("Only the EU endpoint is allowed.".into())));
        let url = crate::transcribe::protocol::url(true);
        assert!(matches!(connect("bad\nkey", &url), Err(ClientError::Auth(m)) if m.contains("characters")));
        assert_eq!(short(&"x".repeat(200)).len(), 80);
    }

    #[test]
    #[allow(clippy::result_large_err)] // the server callback's error type is tungstenite's
    fn handshake_errors_are_explained() {
        // HTTP answers instead of a WebSocket.
        for (status, auth) in [(401u16, true), (403, true), (500, false)] {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = l.local_addr().unwrap().port();
            std::thread::spawn(move || {
                let (s, _) = l.accept().unwrap();
                let _ = tungstenite::accept_hdr(s, move |_req: &tungstenite::handshake::server::Request, _resp| {
                    Err(tungstenite::http::Response::builder().status(status).body(None).unwrap())
                });
            });
            let r = open(format!("ws://127.0.0.1:{port}/").into_client_request().unwrap());
            match r {
                Err(ClientError::Auth(m)) => assert!(auth && m.contains("API key")),
                Err(ClientError::Network(m)) => assert!(!auth && m.contains("HTTP 500")),
                _ => panic!("unexpected"),
            }
        }
        // Nothing listening.
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert!(matches!(open(format!("ws://127.0.0.1:{port}/").into_client_request().unwrap()), Err(ClientError::Network(m)) if m.starts_with("Can't reach")));
    }

    #[test]
    fn sends_audio_and_reads_messages() {
        let (tx, rx) = std::sync::mpsc::channel();
        let url = server(move |mut ws| {
            ws.send(Message::Text(r#"{"type":"Begin","id":"s1"}"#.into())).unwrap();
            ws.send(Message::Text("not json".into())).unwrap();
            ws.send(Message::Ping(vec![1].into())).unwrap();
            ws.send(Message::Text(r#"{"type":"SpeechStarted"}"#.into())).unwrap();
            ws.flush().unwrap();
            // What the client sends: audio, then Terminate, then its close.
            let mut got = Vec::new();
            while let Ok(m) = ws.read() {
                match m {
                    Message::Binary(b) => got.push(format!("audio {}", b.len())),
                    Message::Text(t) => got.push(t.to_string()),
                    Message::Close(_) => {
                        got.push("close".into());
                        break;
                    }
                    _ => {}
                }
            }
            tx.send(got).unwrap();
        });
        let mut c = client(&url);
        let mut msgs = Vec::new();
        while msgs.len() < 2 {
            msgs.extend(poll_some(&mut c).unwrap());
        }
        assert!(matches!(&msgs[0], ServerMsg::Begin { id, .. } if id == "s1"));
        assert_eq!(msgs[1], ServerMsg::Other);
        c.send_audio(&[0u8; 1600]).unwrap();
        c.send_terminate().unwrap();
        c.close();
        let got = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(got, vec!["audio 1600".to_string(), protocol::TERMINATE.to_string(), "close".into()]);
    }

    #[test]
    fn a_close_is_reported_after_what_came_before() {
        // Messages then a close frame: both come back, the close as an Error message.
        let url = server(|mut ws| {
            ws.send(Message::Text(r#"{"type":"Termination","audio_duration_seconds":1,"session_duration_seconds":2}"#.into())).unwrap();
            ws.close(Some(CloseFrame { code: CloseCode::Normal, reason: "bye".into() })).unwrap();
            let _ = ws.flush();
            std::thread::sleep(Duration::from_millis(300));
        });
        let mut c = client(&url);
        std::thread::sleep(Duration::from_millis(100));
        let msgs = poll_some(&mut c).unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[1], ServerMsg::Error { error_code: 1000, error: "bye".into() });
        // After the close, the connection is gone.
        // (until the server drops the socket, reads just find nothing)
        let after = poll_some(&mut c);
        assert!(matches!(after, Err(ClientError::Closed { code: 1006, .. })), "{after:?}");
        let sent = c.send_audio(&[0; 2]);
        assert!(matches!(sent, Err(ClientError::Network(_))), "{sent:?}");

        // A close with nothing before it is an error right away; no frame means a normal close.
        let url = server(|mut ws| {
            ws.close(Some(CloseFrame { code: CloseCode::Policy, reason: "Invalid API key".into() })).unwrap();
            let _ = ws.flush();
            std::thread::sleep(Duration::from_millis(300));
        });
        let mut c = client(&url);
        assert_eq!(poll_some(&mut c).err(), Some(ClientError::Closed { code: 1008, reason: "Invalid API key".into() }));
        let url = server(|mut ws| {
            ws.close(None).unwrap();
            let _ = ws.flush();
            std::thread::sleep(Duration::from_millis(300));
        });
        let mut c = client(&url);
        assert_eq!(poll_some(&mut c).err(), Some(ClientError::Closed { code: 1000, reason: String::new() }));
    }

    #[test]
    fn a_dropped_connection_is_network_trouble() {
        // The server vanishes without a close handshake.
        let url = server(drop);
        let mut c = client(&url);
        std::thread::sleep(Duration::from_millis(50));
        let e = poll_some(&mut c).unwrap_err();
        assert!(matches!(e, ClientError::Network(_) | ClientError::Closed { .. }));
        // Messages that arrived before the connection broke are still returned.
        let url = server(|mut ws| {
            ws.send(Message::Text(r#"{"type":"Begin","id":"s2"}"#.into())).unwrap();
            ws.flush().unwrap();
            let raw = ws.get_mut();
            let _ = raw.shutdown(std::net::Shutdown::Both);
        });
        let mut c = client(&url);
        std::thread::sleep(Duration::from_millis(100));
        let msgs = poll_some(&mut c).unwrap();
        assert!(matches!(&msgs[0], ServerMsg::Begin { .. }));
        assert_eq!(net(tungstenite::Error::AlreadyClosed), ClientError::Closed { code: 1006, reason: String::new() });
        assert!(matches!(net(tungstenite::Error::Utf8(String::new())), ClientError::Network(_)));
    }
}
