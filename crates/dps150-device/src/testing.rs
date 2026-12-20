// SPDX-License-Identifier: GPL-3.0-only
//! A DPS-150 on a pseudo-terminal pair, for tests (Unix only, and only with
//! the `testing` feature outside this crate).
//!
//! The helpers at the top let a test play the device byte by byte. [`Sim`]
//! plays it by itself: it answers the status and identity reads, applies
//! writes, and pushes output readings for a resistive load, much like
//! `tools/sim_dps150.py`.

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use dps150_protocol::{self as proto, reg};
use serialport::{SerialPort, TTYPort};

use crate::{Device, Step};

/// A device frame: `F0 A1 reg len payload sum`.
pub fn reply(r: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = vec![proto::DEVICE, proto::kind::READ, r, payload.len() as u8];
    f.extend_from_slice(payload);
    f.push(proto::checksum(r, payload));
    f
}

pub fn floats(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_le_bytes()).collect()
}

/// A status frame: the front panel set to 3.3 V / 0.5 A, output off.
pub fn status() -> Vec<u8> {
    SimState::default().status()
}

/// Reads what the host sent until `want` bytes arrived or a second passed.
pub fn read_bytes(dev: &mut dyn SerialPort, want: usize) -> Vec<u8> {
    let mut got = Vec::new();
    let end = Instant::now() + Duration::from_secs(1);
    let mut buf = [0u8; 256];
    while got.len() < want && Instant::now() < end {
        if let Ok(n) = dev.read(&mut buf) {
            got.extend_from_slice(&buf[..n]);
        }
    }
    got
}

/// Everything the host sent within `ms` milliseconds.
pub fn drain(dev: &mut dyn SerialPort, ms: u64) -> Vec<u8> {
    let mut got = Vec::new();
    let end = Instant::now() + Duration::from_millis(ms);
    let mut buf = [0u8; 256];
    while Instant::now() < end {
        if let Ok(n) = dev.read(&mut buf) {
            got.extend_from_slice(&buf[..n]);
        }
    }
    got
}

/// Ticks `d` until `done` or five seconds.
pub fn pump(d: &mut Device, steps: &[Step], done: impl Fn(&Device) -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !done(d) && Instant::now() < end {
        d.tick(steps);
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A device on a pty that has sent its status. The third value keeps the
/// pty's slave end open, so bytes sent just before a close stay readable.
pub fn connected() -> (Device, TTYPort, TTYPort) {
    let (mut sim, port) = TTYPort::pair().expect("pty pair");
    sim.set_timeout(Duration::from_millis(50)).unwrap();
    let mut d = Device::new(None);
    d.connect(port.name().as_deref().expect("pty name"), 115_200);
    d.tick(&[]);
    let expect = [
        proto::open_session(),
        proto::set_baud(115_200).unwrap(),
        proto::read(reg::STATUS),
    ]
    .concat();
    assert_eq!(read_bytes(&mut sim, expect.len()), expect);
    // The status arrives in pieces, as it does over USB.
    for piece in status().chunks(32) {
        sim.write_all(piece).unwrap();
        sim.flush().unwrap();
        std::thread::sleep(Duration::from_millis(2));
    }
    pump(&mut d, &[], Device::online);
    assert!(d.online());
    let expect = [
        proto::read(reg::MODEL),
        proto::read(reg::HARDWARE),
        proto::read(reg::FIRMWARE),
    ]
    .concat();
    assert_eq!(read_bytes(&mut sim, expect.len()), expect);
    (d, sim, port)
}

/// What the simulated device holds.
#[derive(Clone, Debug, PartialEq)]
pub struct SimState {
    pub input_v: f32,
    pub set_v: f32,
    pub set_a: f32,
    pub output: bool,
    /// The resistance on the output, ohms.
    pub load_ohms: f32,
    /// A protection code, 0 for none (see [`proto::Protection::from_code`]).
    pub protection: u8,
    pub memories: [(f32, f32); 6],
    pub limits: [f32; 5],
    pub limit_max: [f32; 5],
    pub brightness: u8,
    pub metering: bool,
    pub max_v: f32,
    pub max_a: f32,
    /// Every write received: register and payload.
    pub writes: Vec<(u8, Vec<u8>)>,
}

impl Default for SimState {
    fn default() -> Self {
        SimState {
            input_v: 20.1,
            set_v: 3.3,
            set_a: 0.5,
            output: false,
            load_ohms: 10.0,
            protection: 0,
            memories: std::array::from_fn(|i| ((i + 1) as f32, 0.5)),
            limits: [31.0, 5.2, 155.0, 80.0, 4.5],
            limit_max: [31.0, 5.2, 155.0, 80.0, 30.0],
            brightness: 10,
            metering: true,
            max_v: 30.0,
            max_a: 5.1,
            writes: Vec::new(),
        }
    }
}

impl SimState {
    /// Output volts and amps, and whether the voltage regulates (CV): the
    /// load draws `set_v / load_ohms` unless the current setpoint limits it.
    pub fn output(&self) -> (f32, f32, bool) {
        if !self.output {
            return (0.0, 0.0, true);
        }
        let a = self.set_v / self.load_ohms;
        if a > self.set_a {
            (self.set_a * self.load_ohms, self.set_a, false)
        } else {
            (self.set_v, a, true)
        }
    }

    pub fn status(&self) -> Vec<u8> {
        let (v, a, cv) = self.output();
        let mut f = vec![self.input_v, self.set_v, self.set_a, v, a, v * a, 30.0];
        for (mv, ma) in self.memories {
            f.extend([mv, ma]);
        }
        f.extend(self.limits);
        let mut p = floats(&f);
        p.extend([self.brightness, 0, u8::from(self.metering)]);
        p.extend(floats(&[0.0, 0.0]));
        p.extend([u8::from(self.output), self.protection, u8::from(cv), 0]);
        p.extend(floats(&[self.max_v, self.max_a]));
        p.extend(floats(&self.limit_max));
        assert_eq!(p.len(), proto::STATUS_LEN);
        reply(reg::STATUS, &p)
    }

    /// Applies one host frame and returns the device's answer.
    fn host_frame(&mut self, kind: u8, register: u8, p: &[u8]) -> Vec<u8> {
        let f = || {
            p.get(..4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        };
        match kind {
            proto::kind::READ => match register {
                reg::STATUS => self.status(),
                reg::MODEL => reply(reg::MODEL, b"DPS-150"),
                reg::HARDWARE => reply(reg::HARDWARE, b"V1.0"),
                reg::FIRMWARE => reply(reg::FIRMWARE, b"V1.1"),
                _ => Vec::new(),
            },
            proto::kind::WRITE => {
                self.writes.push((register, p.to_vec()));
                match (register, f()) {
                    (reg::SET_VOLTAGE, Some(v)) => {
                        self.set_v = v;
                        reply(reg::SET_VOLTAGE, p)
                    }
                    (reg::SET_CURRENT, Some(a)) => {
                        self.set_a = a;
                        reply(reg::SET_CURRENT, p)
                    }
                    (reg::OVP..=reg::LVP, Some(v)) => {
                        self.limits[usize::from(register - reg::OVP)] = v;
                        Vec::new()
                    }
                    (reg::MEMORY..reg::OVP, Some(v)) => {
                        let i = usize::from(register - reg::MEMORY);
                        let m = &mut self.memories[i / 2];
                        if i % 2 == 0 {
                            m.0 = v
                        } else {
                            m.1 = v
                        }
                        Vec::new()
                    }
                    (reg::OUTPUT_ENABLE, _) => {
                        self.output = p.first().is_some_and(|b| *b != 0);
                        if self.output {
                            self.protection = 0;
                        }
                        [
                            reply(reg::PROTECTION, &[self.protection]),
                            reply(reg::OUTPUT_ENABLE, &[u8::from(self.output)]),
                        ]
                        .concat()
                    }
                    (reg::BRIGHTNESS, _) => {
                        self.brightness = p.first().copied().unwrap_or(self.brightness);
                        Vec::new()
                    }
                    (reg::METERING, _) => {
                        self.metering = p.first().is_some_and(|b| *b != 0);
                        Vec::new()
                    }
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }

    /// The readings the device pushes by itself, and an over-current trip
    /// when the output current passes the OCP limit.
    fn push(&mut self) -> Vec<u8> {
        let (v, a, cv) = self.output();
        let mut out = Vec::new();
        if self.output && a > self.limits[1] {
            self.output = false;
            self.protection = 2;
            out.extend(reply(reg::PROTECTION, &[2]));
            out.extend(reply(reg::OUTPUT_ENABLE, &[0]));
        }
        out.extend(reply(reg::OUTPUT, &floats(&[v, a, v * a])));
        out.extend(reply(reg::REGULATION, &[u8::from(cv)]));
        out
    }
}

/// A simulated DPS-150 that answers by itself on a pty, until dropped.
pub struct Sim {
    pub port: String,
    state: Arc<Mutex<SimState>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    _slave: TTYPort,
}

/// How often the simulated device pushes its readings.
pub const SIM_PUSH_EVERY: Duration = Duration::from_millis(40);

impl Sim {
    pub fn start() -> Sim {
        let (mut sim, slave) = TTYPort::pair().expect("pty pair");
        sim.set_timeout(Duration::from_millis(5)).unwrap();
        let port = slave.name().expect("pty name");
        let state = Arc::new(Mutex::new(SimState::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (st, flag) = (state.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 256];
            let mut next_push = Instant::now();
            while !flag.load(Ordering::SeqCst) {
                if let Ok(n) = sim.read(&mut chunk) {
                    buf.extend_from_slice(&chunk[..n]);
                }
                let mut out = Vec::new();
                // Host frames: F1 kind reg len payload sum.
                while let Some(start) = buf.iter().position(|b| *b == proto::HOST) {
                    buf.drain(..start);
                    let Some(&len) = buf.get(3) else { break };
                    let end = 4 + usize::from(len) + 1;
                    if buf.len() < end {
                        break;
                    }
                    let (kind, register) = (buf[1], buf[2]);
                    let payload = buf[4..end - 1].to_vec();
                    buf.drain(..end);
                    out.extend(st.lock().unwrap().host_frame(kind, register, &payload));
                }
                if Instant::now() >= next_push {
                    next_push += SIM_PUSH_EVERY;
                    out.extend(st.lock().unwrap().push());
                }
                if !out.is_empty() && sim.write_all(&out).and_then(|()| sim.flush()).is_err() {
                    break;
                }
            }
        });
        Sim {
            port,
            state,
            stop,
            thread: Some(thread),
            _slave: slave,
        }
    }

    /// The simulated device's state, to read or change.
    pub fn state(&self) -> MutexGuard<'_, SimState> {
        self.state.lock().unwrap()
    }
}

impl Drop for Sim {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
