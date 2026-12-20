// SPDX-License-Identifier: GPL-3.0-only
//! The other end of the [`crate::endpoint`]: a program's connection to a
//! running DPS150 Studio.

use std::io::{self, BufReader, ErrorKind};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

use crate::control::{PROTOCOL, Reply, Request};
use crate::endpoint::{Hello, Welcome, read_discovery, read_line, write_line};

/// How long to wait for the window to accept the connection, and to answer.
const CONNECT_WITHIN: Duration = Duration::from_millis(500);
const ANSWER_WITHIN: Duration = Duration::from_secs(15);

pub struct Client {
    out: TcpStream,
    lines: BufReader<TcpStream>,
    /// What the endpoint calls itself, e.g. "DPS150 Studio 0.1.0".
    pub server: String,
}

impl Client {
    /// Connects to the DPS150 Studio that wrote `discovery_file`. Fails with
    /// [`ErrorKind::NotFound`] when there is no such file and
    /// [`ErrorKind::ConnectionRefused`] when the window that wrote it is gone.
    pub fn connect(discovery_file: &Path, client: &str) -> io::Result<Client> {
        let d = read_discovery(discovery_file)?;
        if d.protocol != PROTOCOL {
            return Err(io::Error::other(format!(
                "DPS150 Studio speaks control protocol {}, this program {PROTOCOL}; update the older one",
                d.protocol
            )));
        }
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, d.port));
        let out = TcpStream::connect_timeout(&addr, CONNECT_WITHIN)?;
        out.set_nodelay(true)?;
        out.set_read_timeout(Some(ANSWER_WITHIN))?;
        let mut c = Client {
            lines: BufReader::new(out.try_clone()?),
            out,
            server: String::new(),
        };
        write_line(
            &mut c.out,
            &Hello {
                token: d.token,
                client: client.to_owned(),
            },
        )?;
        let line = c.line()?;
        match serde_json::from_str::<Welcome>(&line) {
            Ok(w) => c.server = w.server,
            Err(_) => {
                let why = match serde_json::from_str::<Reply>(&line) {
                    Ok(Reply::Error(e)) => e,
                    _ => line,
                };
                return Err(io::Error::new(ErrorKind::PermissionDenied, why));
            }
        }
        Ok(c)
    }

    /// Sends one request and waits for its answer. An error means the
    /// connection is broken; a refused request is a [`Reply::Error`].
    pub fn call(&mut self, request: &Request) -> io::Result<Reply> {
        write_line(&mut self.out, request)?;
        let line = self.line()?;
        serde_json::from_str(&line).map_err(io::Error::other)
    }

    fn line(&mut self) -> io::Result<String> {
        read_line(&mut self.lines).ok_or_else(|| {
            io::Error::new(
                ErrorKind::UnexpectedEof,
                "DPS150 Studio closed the connection",
            )
        })
    }
}
