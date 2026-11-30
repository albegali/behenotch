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
                    // Return what arrived before the close; report the close next time.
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
