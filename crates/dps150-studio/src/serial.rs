// SPDX-License-Identifier: GPL-3.0-only
//! The serial port: 8N1 with RTS on, and a reader thread that hands received
//! bytes to the UI thread. Framing is the protocol decoder's job.

use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;
use std::time::Duration;

use serialport::{DataBits, Parity, SerialPort, StopBits};

/// How long a read waits; also bounds how long closing the port takes.
const READ_TIMEOUT: Duration = Duration::from_millis(50);

pub struct Serial {
    port: Option<Box<dyn SerialPort>>,
    alive: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
    tx: Sender<Vec<u8>>,
    rx: Receiver<Vec<u8>>,
    wake: Option<egui::Context>,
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

    /// The UI to wake when data arrives.
    pub fn set_waker(&mut self, ctx: egui::Context) {
        self.wake = Some(ctx);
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

    pub fn open(&mut self, port_name: &str, baud_rate: u32) -> bool {
        self.close();
        self.port_name = port_name.to_owned();
        self.baud_rate = baud_rate;
        let opened = serialport::new(port_name, baud_rate)
            .data_bits(DataBits::Eight)
            .parity(Parity::None)
            .stop_bits(StopBits::One)
            .timeout(READ_TIMEOUT)
            .open();
        let Ok(mut port) = opened else {
            return false;
        };
        // Some USB serial devices only send with RTS raised; a port without
        // the line (a pty) ignores it.
        let _ = port.write_request_to_send(true);
        let Ok(mut reader) = port.try_clone() else {
            return false;
        };
        let alive = Arc::new(AtomicBool::new(true));
        let flag = alive.clone();
        let tx = self.tx.clone();
        let wake = self.wake.clone();
        self.reader = std::thread::Builder::new()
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
                                w.request_repaint();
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
                                w.request_repaint();
                            }
                            break;
                        }
                    }
                }
            })
            .ok();
        if self.reader.is_none() {
            return false;
        }
        self.alive = alive;
        self.port = Some(port);
        true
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
    pub fn send(&mut self, bytes: &[u8]) {
        if !self.is_open() {
            return;
        }
        if let Some(p) = self.port.as_mut()
            && p.write_all(bytes).is_err()
        {
            self.alive.store(false, Ordering::SeqCst);
        }
    }

    /// The bytes received since the last call, in order.
    pub fn received(&mut self) -> Vec<Vec<u8>> {
        self.rx.try_iter().collect()
    }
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
