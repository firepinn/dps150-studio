// SPDX-License-Identifier: GPL-3.0-only
//! Turning the device's byte stream into reports.

use crate::{DEVICE, Protection, checksum, kind, reg};

/// The whole state of the device, the answer to a read of [`reg::STATUS`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub input_voltage: f32,
    pub set_voltage: f32,
    pub set_current: f32,
    pub output_voltage: f32,
    pub output_current: f32,
    pub output_power: f32,
    pub temperature: f32,
    /// Memories 1..=6: (volts, amps).
    pub memories: [(f32, f32); 6],
    /// OVP, OCP, OPP, OTP, LVP, as in [`crate::Limit::index`].
    pub limits: [f32; 5],
    pub brightness: u8,
    pub volume: u8,
    pub metering: bool,
    pub amp_hours: f32,
    pub watt_hours: f32,
    pub output_on: bool,
    pub protection: Protection,
    /// Constant voltage (true) or constant current.
    pub constant_voltage: bool,
    /// The highest settable voltage and current (they follow the input).
    pub max_voltage: f32,
    pub max_current: f32,
    /// The highest value each protection limit accepts.
    pub limit_max: [f32; 5],
}

/// Length of the [`Status`] payload.
pub const STATUS_LEN: usize = 139;

impl Status {
    fn parse(p: &[u8]) -> Option<Status> {
        if p.len() < STATUS_LEN {
            return None;
        }
        let f = |at: usize| f32::from_le_bytes([p[at], p[at + 1], p[at + 2], p[at + 3]]);
        let floats = |at: usize| std::array::from_fn(|i| f(at + i * 4));
        Some(Status {
            input_voltage: f(0),
            set_voltage: f(4),
            set_current: f(8),
            output_voltage: f(12),
            output_current: f(16),
            output_power: f(20),
            temperature: f(24),
            memories: std::array::from_fn(|i| (f(28 + i * 8), f(32 + i * 8))),
            limits: floats(76),
            brightness: p[96],
            volume: p[97],
            metering: p[98] != 0,
            amp_hours: f(99),
            watt_hours: f(103),
            output_on: p[107] != 0,
            protection: Protection::from_code(p[108]),
            constant_voltage: p[109] != 0,
            max_voltage: f(111),
            max_current: f(115),
            limit_max: floats(119),
        })
    }
}

/// One thing the device said.
#[derive(Clone, Debug, PartialEq)]
pub enum Report {
    Status(Box<Status>),
    InputVoltage(f32),
    /// Measured output: volts, amps, watts.
    Output(f32, f32, f32),
    Temperature(f32),
    /// The device echoes setpoint writes.
    SetVoltage(f32),
    SetCurrent(f32),
    AmpHours(f32),
    WattHours(f32),
    OutputOn(bool),
    Protection(Protection),
    ConstantVoltage(bool),
    Model(String),
    Hardware(String),
    Firmware(String),
    MaxVoltage(f32),
    MaxCurrent(f32),
    /// A well-formed frame this crate does not interpret.
    Other {
        register: u8,
        payload: Vec<u8>,
    },
}

impl Report {
    fn parse(register: u8, p: &[u8]) -> Report {
        let f = |at: usize| {
            p.get(at..at + 4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        };
        let text = || {
            String::from_utf8_lossy(p)
                .trim_end_matches('\0')
                .trim()
                .to_owned()
        };
        let parsed = match register {
            reg::STATUS => Status::parse(p).map(|s| Report::Status(Box::new(s))),
            reg::INPUT_VOLTAGE => f(0).map(Report::InputVoltage),
            reg::OUTPUT => match (f(0), f(4), f(8)) {
                (Some(v), Some(a), Some(w)) => Some(Report::Output(v, a, w)),
                _ => None,
            },
            reg::TEMPERATURE => f(0).map(Report::Temperature),
            reg::SET_VOLTAGE => f(0).map(Report::SetVoltage),
            reg::SET_CURRENT => f(0).map(Report::SetCurrent),
            reg::CAPACITY => f(0).map(Report::AmpHours),
            reg::ENERGY => f(0).map(Report::WattHours),
            reg::MAX_VOLTAGE => f(0).map(Report::MaxVoltage),
            reg::MAX_CURRENT => f(0).map(Report::MaxCurrent),
            reg::OUTPUT_ENABLE => p.first().map(|b| Report::OutputOn(*b != 0)),
            reg::PROTECTION => p
                .first()
                .map(|b| Report::Protection(Protection::from_code(*b))),
            reg::REGULATION => p.first().map(|b| Report::ConstantVoltage(*b != 0)),
            reg::MODEL => Some(Report::Model(text())),
            reg::HARDWARE => Some(Report::Hardware(text())),
            reg::FIRMWARE => Some(Report::Firmware(text())),
            _ => None,
        };
        parsed.unwrap_or_else(|| Report::Other {
            register,
            payload: p.to_vec(),
        })
    }
}

/// Collects bytes as they arrive and yields the frames in them. Frames may be
/// split over reads; bytes outside a frame and frames with a bad checksum are
/// dropped.
#[derive(Debug, Default)]
pub struct Decoder {
    buf: Vec<u8>,
    dropped: u64,
}

/// More than a frame can hold: without a frame start in it, the buffer is noise.
const MAX_FRAME: usize = 4 + 255 + 1;

impl Decoder {
    pub fn new() -> Decoder {
        Decoder::default()
    }

    /// Bytes thrown away so far (noise and frames with a bad checksum).
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Adds received bytes and returns the reports completed by them.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Report> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        let mut at = 0;
        loop {
            // Find the next frame start.
            let Some(start) = self.buf[at..]
                .windows(2)
                .position(|w| w == [DEVICE, kind::READ])
                .map(|i| at + i)
            else {
                // Keep a trailing header byte: its second byte may be on its
                // way. Not one already read as part of a frame, such as a
                // checksum that happens to be 0xF0.
                let keep = usize::from(at < self.buf.len() && self.buf.last() == Some(&DEVICE));
                let drop_to = self.buf.len() - keep;
                self.dropped += (drop_to - at) as u64;
                at = drop_to;
                break;
            };
            self.dropped += (start - at) as u64;
            at = start;
            let Some(&len) = self.buf.get(at + 3) else {
                break;
            };
            let end = at + 4 + usize::from(len) + 1;
            if end > self.buf.len() {
                break;
            }
            let register = self.buf[at + 2];
            let payload = &self.buf[at + 4..end - 1];
            if checksum(register, payload) == self.buf[end - 1] {
                out.push(Report::parse(register, payload));
                at = end;
            } else {
                // Not a frame after all (or a damaged one): look past its header.
                self.dropped += 1;
                at += 1;
            }
        }
        self.buf.drain(..at);
        if self.buf.len() > MAX_FRAME * 2 {
            self.dropped += self.buf.len() as u64;
            self.buf.clear();
        }
        out
    }
}
