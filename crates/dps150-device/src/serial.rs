// SPDX-License-Identifier: GPL-3.0-only
//! The serial port: 8N1 with RTS on, and a reader thread that hands received
//! bytes to the thread that owns the [`crate::Device`]. Framing is the protocol
//! decoder's job.

use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serialport::{DataBits, Parity, SerialPort, StopBits};

use crate::Waker;

/// How long a read waits; also bounds how long closing the port takes.
const READ_TIMEOUT: Duration = Duration::from_millis(50);
/// How long one frame may take to go out before the port counts as lost.
const WRITE_WITHIN: Duration = Duration::from_millis(1000);

pub struct Serial {
    port: Option<Box<dyn SerialPort>>,
    alive: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
    tx: Sender<Vec<u8>>,
    rx: Receiver<Vec<u8>>,
    wake: Option<Waker>,
    pub port_name: String,
    pub baud_rate: u32,
}

impl Serial {
    pub fn new() -> Serial {
        let (tx, rx) = channel();
        Serial {
            port: None,
            alive: Arc::new(AtomicBool::new(false)),
            reader: None,
            tx,
            rx,
            wake: None,
            port_name: String::new(),
            baud_rate: 115_200,
        }
    }

    /// Called from the reader thread when data arrives or the port is lost.
    pub fn set_waker(&mut self, wake: Waker) {
        self.wake = Some(wake);
    }

    /// The serial ports present, sorted.
    pub fn port_names() -> Vec<String> {
        let mut names: Vec<String> = serialport::available_ports()
            .unwrap_or_default()
            .into_iter()
            // Linux lists every legacy 8250 slot (ttyS0..31); keep the ports
            // that are actually there.
            .filter(|p| {
                cfg!(windows) || !matches!(p.port_type, serialport::SerialPortType::Unknown)
            })
            .map(|p| p.port_name)
            .collect();
        names.sort();
        names.dedup();
        names
    }

    /// The port is open and its device has not gone away.
    pub fn is_open(&self) -> bool {
        self.port.is_some() && self.alive.load(Ordering::SeqCst)
    }

    pub fn open(&mut self, port_name: &str, baud_rate: u32) -> std::io::Result<()> {
        self.close();
        self.port_name = port_name.to_owned();
        self.baud_rate = baud_rate;
        let mut port = serialport::new(port_name, baud_rate)
            .data_bits(DataBits::Eight)
            .parity(Parity::None)
            .stop_bits(StopBits::One)
            .timeout(READ_TIMEOUT)
            .open()?;
        // Some USB serial devices only send with RTS raised; a port without
        // the line (a pty) ignores it.
        let _ = port.write_request_to_send(true);
        let mut reader = port.try_clone()?;
        let alive = Arc::new(AtomicBool::new(true));
        let flag = alive.clone();
        let tx = self.tx.clone();
        let wake = self.wake.clone();
        self.reader = Some(
            std::thread::Builder::new()
                .name("serial-reader".into())
                .spawn(move || {
                    let mut buf = vec![0u8; 4096];
                    while flag.load(Ordering::SeqCst) {
                        match reader.read(&mut buf) {
                            // Nothing yet (some drivers say so instead of timing out).
                            Ok(0) => std::thread::sleep(READ_TIMEOUT),
                            Ok(n) => {
                                if tx.send(buf[..n].to_vec()).is_err() {
                                    break;
                                }
                                if let Some(w) = &wake {
                                    w();
                                }
                            }
                            Err(e)
                                if matches!(
                                    e.kind(),
                                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted
                                ) => {}
                            Err(_) => {
                                // The device went away.
                                flag.store(false, Ordering::SeqCst);
                                if let Some(w) = &wake {
                                    w();
                                }
                                break;
                            }
                        }
                    }
                })?,
        );
        self.alive = alive;
        self.port = Some(port);
        Ok(())
    }

    pub fn close(&mut self) {
        self.alive.store(false, Ordering::SeqCst);
        self.port = None;
        if let Some(r) = self.reader.take() {
            let _ = r.join();
        }
        while self.rx.try_recv().is_ok() {}
    }

    /// Writes while the port is open; a failed write marks the port lost.
    ///
    /// The port's timeout (made short for the reader) also bounds each
    /// write, and a DPS-150 that was just opened, or closed a moment ago by
    /// another program, sometimes takes no data for longer than that. So a
    /// write that times out goes on with what is left until [`WRITE_WITHIN`];
    /// only a device still not taking data by then counts as lost.
    pub fn send(&mut self, bytes: &[u8]) {
        if !self.is_open() {
            return;
        }
        let Some(p) = self.port.as_mut() else {
            return;
        };
        if write_patiently(p, bytes, WRITE_WITHIN).is_err() {
            self.alive.store(false, Ordering::SeqCst);
        }
    }

    /// The bytes received since the last call, in order.
    pub fn received(&mut self) -> Vec<Vec<u8>> {
        self.rx.try_iter().collect()
    }
}

/// Writes all of `bytes`, going on after timeouts until `within` has
/// passed. Every byte goes out once: a timed-out write may have sent part of
/// them, and only the rest is sent again.
fn write_patiently(w: &mut impl Write, bytes: &[u8], within: Duration) -> std::io::Result<()> {
    let end = Instant::now() + within;
    let mut rest = bytes;
    while !rest.is_empty() {
        match w.write(rest) {
            Ok(0) => return Err(std::io::ErrorKind::WriteZero.into()),
            Ok(n) => rest = &rest[n..],
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::Interrupted
                ) && Instant::now() < end => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

impl Default for Serial {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Serial {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Times out every other write and takes at most two bytes at a time.
    struct Stalling {
        got: Vec<u8>,
        calls: usize,
        never: bool,
    }

    impl Write for Stalling {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.calls += 1;
            if self.never || self.calls % 2 == 1 {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            let n = buf.len().min(2);
            self.got.extend_from_slice(&buf[..n]);
            Ok(n)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_slow_port_gets_each_byte_once() {
        let mut w = Stalling {
            got: Vec::new(),
            calls: 0,
            never: false,
        };
        write_patiently(&mut w, &[1, 2, 3, 4, 5], Duration::from_secs(1)).unwrap();
        assert_eq!(w.got, [1, 2, 3, 4, 5]);

        let mut stuck = Stalling {
            got: Vec::new(),
            calls: 0,
            never: true,
        };
        let e = write_patiently(&mut stuck, &[1], Duration::from_millis(20)).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::TimedOut);
    }
}
