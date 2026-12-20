// SPDX-License-Identifier: GPL-3.0-only
//! A [`Device`] without a window: a thread that owns it, ticks it, and carries
//! out the requests sent to it.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::Device;
use crate::control::{self, Reply, Request};

/// The longest the thread sleeps between ticks.
const TICK: Duration = Duration::from_millis(10);

type Job = (Request, Sender<Reply>);

pub struct Headless {
    tx: Option<Sender<Job>>,
    thread: Option<JoinHandle<()>>,
}

impl Headless {
    pub fn start() -> Headless {
        let (tx, rx) = channel::<Job>();
        let thread = std::thread::Builder::new()
            .name("dps150".into())
            .spawn(move || run(&rx))
            .ok();
        Headless {
            tx: thread.is_some().then_some(tx),
            thread,
        }
    }

    /// The thread runs; it stops only if something in it panicked.
    pub fn alive(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// Carries out `request` and returns the answer.
    pub fn call(&self, request: Request) -> Reply {
        let (tx, rx) = channel();
        let sent = self
            .tx
            .as_ref()
            .is_some_and(|t| t.send((request, tx)).is_ok());
        if !sent {
            return Reply::Error("the device thread has stopped".into());
        }
        rx.recv()
            .unwrap_or_else(|_| Reply::Error("the device thread has stopped".into()))
    }
}

impl Default for Headless {
    fn default() -> Self {
        Self::start()
    }
}

impl Drop for Headless {
    /// Ends the session and closes the port; the output stays as it is.
    fn drop(&mut self) {
        self.tx = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run(rx: &Receiver<Job>) {
    let mut d = Device::new(None);
    loop {
        match rx.recv_timeout(d.next_wakeup().min(TICK)) {
            Ok((request, reply)) => {
                // Take in what arrived first, so the answer is current.
                d.tick(&[]);
                let _ = reply.send(control::handle(&mut d, request));
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        d.tick(&[]);
        // Nobody shows these here; what they say is in the state.
        d.notices.clear();
    }
    d.disconnect();
}
