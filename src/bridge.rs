use crate::policy::{Action, validate};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

pub const MAX_FRAME: usize = 64 * 1024;
pub type Outcome = Result<Value, String>;

#[derive(Clone)]
pub struct Request {
    pub action: Action,
    pub source: &'static str,
    pub reply: mpsc::Sender<Outcome>,
    pub cancelled: Arc<AtomicBool>,
    pub expires: Instant,
}

impl Request {
    pub fn live(&self) -> bool {
        !self.cancelled.load(Ordering::SeqCst) && Instant::now() < self.expires
    }

    pub fn finish(self, result: Outcome) {
        let _ = self.reply.send(result);
    }
}

#[derive(Serialize, Deserialize)]
struct Connection {
    address: SocketAddr,
    token: String,
}

#[derive(Serialize, Deserialize)]
struct Envelope {
    token: String,
    action: Action,
}

pub struct Host {
    _lock: File,
    descriptor: PathBuf,
}

impl Host {
    pub fn start(
        dir: &Path,
        send: impl Fn(Request) -> Result<(), String> + Send + 'static,
    ) -> Result<Self, String> {
        fs::create_dir_all(dir).map_err(|e| format!("Cannot create profile directory: {e}"))?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("instance.lock"))
            .map_err(|e| e.to_string())?;
        lock.try_lock()
            .map_err(|_| "This profile is already open in another Volteia window.")?;
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
        let address = listener.local_addr().map_err(|e| e.to_string())?;
        let token: String = rand::random::<[u8; 32]>()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let descriptor = dir.join("control.json");
        let bytes = serde_json::to_vec(&Connection {
            address,
            token: token.clone(),
        })
        .map_err(|e| e.to_string())?;
        fs::write(dir.join("control.json.tmp"), bytes).map_err(|e| e.to_string())?;
        fs::rename(dir.join("control.json.tmp"), &descriptor).map_err(|e| e.to_string())?;
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
                let result = (|| -> Outcome {
                    let frame = read_frame(&mut BufReader::new(&mut stream))
                        .map_err(|_| "Invalid local request.")?;
                    let envelope: Envelope =
                        serde_json::from_slice(&frame).map_err(|_| "Invalid local request.")?;
                    if envelope.token.len() != token.len()
                        || !envelope
                            .token
                            .bytes()
                            .zip(token.bytes())
                            .fold(true, |same, (a, b)| same & (a == b))
                    {
                        return Err("Local authentication failed.".into());
                    }
                    validate(&envelope.action)?;
                    let (reply, receiver) = mpsc::channel();
                    let cancelled = Arc::new(AtomicBool::new(false));
                    send(Request {
                        action: envelope.action,
                        source: "MCP",
                        reply,
                        cancelled: cancelled.clone(),
                        expires: Instant::now() + Duration::from_secs(90),
                    })?;
                    let result = receiver
                        .recv_timeout(Duration::from_secs(90))
                        .unwrap_or_else(|_| {
                            Err("Request expired; an unapproved action was not executed.".into())
                        });
                    cancelled.store(true, Ordering::SeqCst);
                    result
                })();
                if let Ok(bytes) = serde_json::to_vec(&result) {
                    let _ = stream.write_all(&bytes);
                    let _ = stream.write_all(b"\n");
                }
            }
        });
        Ok(Self {
            _lock: lock,
            descriptor,
        })
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.descriptor);
    }
}

pub fn call(dir: &Path, action: Action) -> Outcome {
    validate(&action)?;
    let bytes = fs::read(dir.join("control.json"))
        .map_err(|_| "Volteia is not running with this profile. Open the browser first.")?;
    if bytes.len() > 4096 {
        return Err("Invalid local connection file.".into());
    }
    let connection: Connection =
        serde_json::from_slice(&bytes).map_err(|_| "Invalid local connection file.")?;
    if !connection.address.ip().is_loopback() || connection.token.len() != 64 {
        return Err("Refusing a non-local or invalid browser connection.".into());
    }
    let mut stream = TcpStream::connect_timeout(&connection.address, Duration::from_secs(2))
        .map_err(|_| "Cannot reach Volteia. Reopen the browser with this profile.")?;
    stream
        .set_read_timeout(Some(Duration::from_secs(95)))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(3)))
        .map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec(&Envelope {
        token: connection.token,
        action,
    })
    .map_err(|e| e.to_string())?;
    stream
        .write_all(&bytes)
        .and_then(|_| stream.write_all(b"\n"))
        .map_err(|_| "Cannot send local request.")?;
    let frame = read_frame(&mut BufReader::new(stream)).map_err(|_| "Browser request timed out or the connection closed. Check the browser before retrying a change.")?;
    serde_json::from_slice::<Outcome>(&frame).map_err(|_| String::from("Invalid browser reply."))?
}

pub fn read_frame(reader: &mut impl BufRead) -> std::io::Result<Vec<u8>> {
    let mut frame = Vec::new();
    loop {
        let buffer = reader.fill_buf()?;
        if buffer.is_empty() {
            return if frame.is_empty() {
                Ok(frame)
            } else {
                Err(std::io::ErrorKind::UnexpectedEof.into())
            };
        }
        let end = buffer.iter().position(|b| *b == b'\n').map(|i| i + 1);
        let take = end.unwrap_or(buffer.len());
        if frame.len() + take > MAX_FRAME {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        frame.extend_from_slice(&buffer[..take]);
        reader.consume(take);
        if end.is_some() {
            return Ok(frame);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn framing_is_bounded_and_requires_a_line_ending() {
        assert_eq!(read_frame(&mut &b"{}\n"[..]).unwrap(), b"{}\n");
        assert!(read_frame(&mut &b"{}"[..]).is_err());
        assert!(read_frame(&mut vec![b'x'; MAX_FRAME + 1].as_slice()).is_err());
    }
}
