// SPDX-License-Identifier: GPL-3.0-only
//! The control endpoint of DPS150 Studio: how another program on the same
//! computer drives the device while the window has it open.
//!
//! The window listens on a loopback TCP port chosen by the system and writes
//! the port and a random token to a [`Discovery`] file that only its user can
//! read. A client connects, sends a [`Hello`] with the token as its first
//! line, and then one [`Request`] per line; each gets one [`Reply`] line. The
//! requests are carried out on the thread that owns the [`Device`], when it
//! calls [`Endpoint::serve`], so the window shows each change as it happens.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::control::{self, PROTOCOL, Reply, Request};
use crate::{Device, Waker};

/// The longest line a client may send.
const MAX_LINE: u64 = 64 * 1024;

/// How long a client's request may wait for the window to carry it out.
const ANSWER_WITHIN: Duration = Duration::from_secs(10);

/// What the discovery file holds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Discovery {
    pub protocol: u32,
    /// The TCP port on 127.0.0.1.
    pub port: u16,
    pub token: String,
    pub pid: u32,
}

/// A client's first line.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    pub token: String,
    /// Who is connecting, e.g. "Claude Code".
    pub client: String,
}

/// The endpoint's answer to a [`Hello`] with the right token.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Welcome {
    pub protocol: u32,
    /// The program serving, e.g. "DPS150 Studio 0.1.0".
    pub server: String,
}

/// Where DPS150 Studio writes its [`Discovery`] file: the environment
/// variable `DPS150_CONTROL_FILE` if set, else a per-user runtime folder.
pub fn default_discovery_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("DPS150_CONTROL_FILE") {
        return Some(PathBuf::from(p));
    }
    let var = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let dir = if cfg!(windows) {
        var("LOCALAPPDATA")?
    } else if cfg!(target_os = "macos") {
        var("HOME")?.join("Library/Caches")
    } else {
        var("XDG_RUNTIME_DIR").or_else(|| var("HOME").map(|h| h.join(".cache")))?
    };
    Some(dir.join("dps150-studio").join("control.json"))
}

/// Something that happened at the endpoint, for the window to show.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// A client presented the token; `client` is what it calls itself.
    Attached {
        client: String,
    },
    Detached {
        client: String,
    },
    /// A request was carried out (or refused).
    Handled(Request),
}

enum Message {
    Job(Request, Sender<Reply>),
    Event(Event),
}

pub struct Endpoint {
    addr: SocketAddr,
    file: PathBuf,
    token: String,
    stop: Arc<AtomicBool>,
    rx: Receiver<Message>,
}

impl Endpoint {
    /// Listens on 127.0.0.1 and writes the discovery file to `file`. `server`
    /// is the name given to clients; `wake` is called when a request waits.
    pub fn start(file: &Path, server: &str, wake: Option<Waker>) -> io::Result<Endpoint> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let addr = listener.local_addr()?;
        let token = new_token()?;
        write_discovery(
            file,
            &Discovery {
                protocol: PROTOCOL,
                port: addr.port(),
                token: token.clone(),
                pid: std::process::id(),
            },
        )?;
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        let shared = Shared {
            token: token.clone(),
            server: server.to_owned(),
            tx,
            wake,
            stop: stop.clone(),
        };
        std::thread::Builder::new()
            .name("control-listener".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    if shared.stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = stream else { continue };
                    let shared = shared.clone();
                    let _ = std::thread::Builder::new()
                        .name("control-client".into())
                        .spawn(move || shared.client(stream));
                }
            })?;
        Ok(Endpoint {
            addr,
            file: file.to_owned(),
            token,
            stop,
            rx,
        })
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// Carries out the requests waiting, in order, and says what happened.
    pub fn serve(&self, d: &mut Device) -> Vec<Event> {
        let mut events = Vec::new();
        for m in self.rx.try_iter() {
            match m {
                Message::Job(request, reply) => {
                    let _ = reply.send(control::handle(d, request.clone()));
                    events.push(Event::Handled(request));
                }
                Message::Event(e) => events.push(e),
            }
        }
        events
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wakes the listener so it sees the flag; clients see the channel close.
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
        // Another instance may have written its own file since.
        if read_discovery(&self.file).is_ok_and(|d| d.token == self.token) {
            let _ = std::fs::remove_file(&self.file);
        }
    }
}

#[derive(Clone)]
struct Shared {
    token: String,
    server: String,
    tx: Sender<Message>,
    wake: Option<Waker>,
    stop: Arc<AtomicBool>,
}

impl Shared {
    fn send(&self, m: Message) -> bool {
        let ok = self.tx.send(m).is_ok();
        if let Some(w) = &self.wake {
            w();
        }
        ok
    }

    fn client(&self, stream: TcpStream) {
        let _ = stream.set_nodelay(true);
        let Ok(mut out) = stream.try_clone() else {
            return;
        };
        let mut lines = BufReader::new(stream);
        let Some(hello) = read_line(&mut lines) else {
            return;
        };
        let hello: Hello = match serde_json::from_str(&hello) {
            Ok(h) => h,
            Err(_) => {
                let _ = write_line(&mut out, &Reply::Error("expected a hello".into()));
                return;
            }
        };
        if !same(&hello.token, &self.token) {
            let _ = write_line(&mut out, &Reply::Error("wrong token".into()));
            return;
        }
        let welcome = Welcome {
            protocol: PROTOCOL,
            server: self.server.clone(),
        };
        if write_line(&mut out, &welcome).is_err() {
            return;
        }
        let client = hello.client;
        self.send(Message::Event(Event::Attached {
            client: client.clone(),
        }));
        while let Some(line) = read_line(&mut lines) {
            if self.stop.load(Ordering::SeqCst) {
                break;
            }
            let reply = match serde_json::from_str::<Request>(&line) {
                Err(e) => Reply::Error(format!("not a request: {e}")),
                Ok(request) => {
                    let (tx, rx) = channel();
                    if !self.send(Message::Job(request, tx)) {
                        break;
                    }
                    rx.recv_timeout(ANSWER_WITHIN).unwrap_or_else(|_| {
                        Reply::Error("DPS150 Studio did not answer in time".into())
                    })
                }
            };
            if write_line(&mut out, &reply).is_err() {
                break;
            }
        }
        self.send(Message::Event(Event::Detached { client }));
    }
}

/// One line, without its end; None at the end of the stream, on an error or
/// for a line that is too long.
pub(crate) fn read_line(r: &mut impl BufRead) -> Option<String> {
    let mut line = String::new();
    match r.by_ref().take(MAX_LINE).read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) if !line.ends_with('\n') => None,
        Ok(_) => Some(line.trim_end().to_owned()),
    }
}

pub(crate) fn write_line(w: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(value).map_err(io::Error::other)?;
    line.push(b'\n');
    w.write_all(&line)?;
    w.flush()
}

/// Compares in a time that does not depend on where they differ.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0, |acc, (x, y)| acc | (x ^ y))
            == 0
}

fn new_token() -> io::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn read_discovery(file: &Path) -> io::Result<Discovery> {
    let text = std::fs::read_to_string(file)?;
    serde_json::from_str(&text).map_err(io::Error::other)
}

/// Writes the file readable by its owner only, whole or not at all.
fn write_discovery(file: &Path, d: &Discovery) -> io::Result<()> {
    let dir = file
        .parent()
        .ok_or_else(|| io::Error::other("discovery file without a folder"))?;
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)?;
    let tmp = file.with_extension(format!("tmp{}", std::process::id()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut f = opts.open(&tmp)?;
    f.write_all(&serde_json::to_vec_pretty(d).map_err(io::Error::other)?)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, file)
}
