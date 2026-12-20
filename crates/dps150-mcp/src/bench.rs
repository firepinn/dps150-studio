// SPDX-License-Identifier: GPL-3.0-only
//! Which way requests reach the device: through a running DPS150 Studio, or
//! over the serial port directly.
//!
//! Only one program can open the serial port. While DPS150 Studio runs and
//! lets agents in, requests go through its window, which carries them out on
//! the device it has open and shows each change. Otherwise this program opens
//! the port itself. The choice is made again on every request that does not
//! find this program holding the port, so starting or closing the window
//! between requests is fine.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use dps150_device::Headless;
use dps150_device::client::Client;
use dps150_device::control::{LinkState, Reply, Request};
use schemars::JsonSchema;
use serde::Serialize;

/// Which way to reach the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy {
    /// Through DPS150 Studio when it runs, else directly.
    Auto,
    /// Only over the serial port; DPS150 Studio is not looked for.
    Direct,
    /// Only through DPS150 Studio.
    Studio,
}

/// The way a request went.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Via {
    /// Through the open DPS150 Studio window.
    Studio,
    /// Over the serial port, opened by this server.
    Direct,
}

pub struct Bench {
    policy: Policy,
    discovery: Option<PathBuf>,
    /// The name the window shows for this connection.
    client: Mutex<String>,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    studio: Option<Client>,
    direct: Option<Headless>,
    /// The direct link has a port open (or is opening one).
    direct_holds_port: bool,
}

impl Bench {
    /// `discovery` is where DPS150 Studio announces itself; none disables
    /// looking for it.
    pub fn new(policy: Policy, discovery: Option<PathBuf>) -> Bench {
        Bench {
            policy,
            discovery,
            client: Mutex::new("An AI agent".into()),
            inner: Mutex::new(Inner::default()),
        }
    }

    /// Names the MCP client, e.g. "Claude Code", for the window to show.
    pub fn set_client(&self, name: &str) {
        *self.client.lock().unwrap_or_else(|e| e.into_inner()) = name.to_owned();
    }

    /// Carries out `request` the current way, without blocking the runtime.
    pub async fn call(self: &Arc<Self>, request: Request) -> Result<(Reply, Via), String> {
        let me = self.clone();
        tokio::task::spawn_blocking(move || me.call_blocking(request))
            .await
            .map_err(|e| format!("internal error: {e}"))?
    }

    fn call_blocking(&self, request: Request) -> Result<(Reply, Via), String> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        // A port this program opened stays in use until it is closed.
        if inner.direct_holds_port {
            return Ok((self.direct(&mut inner, request), Via::Direct));
        }
        if self.policy != Policy::Direct {
            let mut why = String::new();
            // Twice: a window that was restarted leaves a broken connection.
            for _ in 0..2 {
                if inner.studio.is_none() {
                    match self
                        .discovery
                        .as_deref()
                        .map(|f| Client::connect(f, &self.client_name()))
                    {
                        Some(Ok(c)) => inner.studio = Some(c),
                        Some(Err(e)) => why = e.to_string(),
                        None => why = "no folder to look for it in".into(),
                    }
                }
                let Some(c) = inner.studio.as_mut() else {
                    break;
                };
                match c.call(&request) {
                    Ok(reply) => return Ok((reply, Via::Studio)),
                    Err(e) => {
                        why = e.to_string();
                        inner.studio = None;
                    }
                }
            }
            if self.policy == Policy::Studio {
                return Err(format!(
                    "DPS150 Studio cannot be reached ({why}). Is it running, with \
                     Settings › AI agents › \"Let AI agents control the device\" on?"
                ));
            }
        }
        Ok((self.direct(&mut inner, request), Via::Direct))
    }

    fn client_name(&self) -> String {
        self.client
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn direct(&self, inner: &mut Inner, request: Request) -> Reply {
        // A thread that died has let go of the port; start a new one.
        if inner.direct.as_ref().is_some_and(|h| !h.alive()) {
            inner.direct = None;
        }
        let reply = inner
            .direct
            .get_or_insert_with(Headless::start)
            .call(request);
        if let Reply::State(s) = &reply {
            inner.direct_holds_port = s.link != LinkState::Offline;
        }
        reply
    }
}
