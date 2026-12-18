// SPDX-License-Identifier: GPL-3.0-only
//! The serial protocol of the FNIRSI DPS-150 bench power supply.
//!
//! The DPS-150 is a USB CDC serial device. Both directions use the same frame:
//!
//! ```text
//! header  kind  register  length  payload…  checksum
//! ```
//!
//! The host sends header `0xF1`, the device answers with `0xF0`. The checksum
//! is `(register + length + sum(payload)) mod 256`. Values are little-endian
//! IEEE-754 `f32` or single bytes. The device pushes readings by itself once a
//! session is open, and answers a read of register `0xFF` with its whole state.
//!
//! The protocol facts come from the public descriptions by cho45
//! (<https://github.com/cho45/fnirsi-dps-150>) and Philipp-IoT
//! (<https://philipp-iot.github.io/fnirsi_protocol/>), and from tests against the
//! device. This crate only builds and decodes frames; it does no I/O.

mod decode;

pub use decode::{Decoder, Report, STATUS_LEN, Status};

/// The first byte of a frame the host sends.
pub const HOST: u8 = 0xF1;
/// The first byte of a frame the device sends.
pub const DEVICE: u8 = 0xF0;

/// The second byte: what a frame does.
pub mod kind {
    /// A read request, and every frame the device sends.
    pub const READ: u8 = 0xA1;
    /// The serial speed.
    pub const BAUD: u8 = 0xB0;
    /// A register write.
    pub const WRITE: u8 = 0xB1;
    /// Restart into the firmware update mode.
    pub const UPDATE: u8 = 0xC0;
    /// Open (1) or close (0) the session.
    pub const SESSION: u8 = 0xC1;
}

/// Registers.
pub mod reg {
    pub const INPUT_VOLTAGE: u8 = 0xC0;
    pub const SET_VOLTAGE: u8 = 0xC1;
    pub const SET_CURRENT: u8 = 0xC2;
    /// Output voltage, current and power, three floats.
    pub const OUTPUT: u8 = 0xC3;
    pub const TEMPERATURE: u8 = 0xC4;
    /// Memory 1 voltage; current follows, then memory 2 up to `0xD0`.
    pub const MEMORY: u8 = 0xC5;
    pub const OVP: u8 = 0xD1;
    pub const OCP: u8 = 0xD2;
    pub const OPP: u8 = 0xD3;
    pub const OTP: u8 = 0xD4;
    pub const LVP: u8 = 0xD5;
    pub const BRIGHTNESS: u8 = 0xD6;
    pub const VOLUME: u8 = 0xD7;
    pub const METERING: u8 = 0xD8;
    pub const CAPACITY: u8 = 0xD9;
    pub const ENERGY: u8 = 0xDA;
    pub const OUTPUT_ENABLE: u8 = 0xDB;
    pub const PROTECTION: u8 = 0xDC;
    pub const REGULATION: u8 = 0xDD;
    pub const MODEL: u8 = 0xDE;
    pub const HARDWARE: u8 = 0xDF;
    pub const FIRMWARE: u8 = 0xE0;
    pub const MAX_VOLTAGE: u8 = 0xE2;
    pub const MAX_CURRENT: u8 = 0xE3;
    /// The whole state, see [`crate::Status`].
    pub const STATUS: u8 = 0xFF;
}

/// The serial speeds the device knows, in the order of their codes (1..=5).
pub const BAUD_RATES: [u32; 5] = [9600, 19200, 38400, 57600, 115_200];

/// The protection limits, in register order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Limit {
    /// Over-voltage, volts.
    Ovp,
    /// Over-current, amperes.
    Ocp,
    /// Over-power, watts.
    Opp,
    /// Over-temperature, °C.
    Otp,
    /// Input under-voltage, volts.
    Lvp,
}

impl Limit {
    pub const ALL: [Limit; 5] = [Limit::Ovp, Limit::Ocp, Limit::Opp, Limit::Otp, Limit::Lvp];

    pub fn register(self) -> u8 {
        match self {
            Limit::Ovp => reg::OVP,
            Limit::Ocp => reg::OCP,
            Limit::Opp => reg::OPP,
            Limit::Otp => reg::OTP,
            Limit::Lvp => reg::LVP,
        }
    }

    /// Position in [`Status::limits`].
    pub fn index(self) -> usize {
        usize::from(self.register() - reg::OVP)
    }
}

/// Why the device switched its output off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Protection {
    #[default]
    None,
    Ovp,
    Ocp,
    Opp,
    Otp,
    Lvp,
    /// Reverse connection.
    Rep,
}

impl Protection {
    pub fn from_code(code: u8) -> Protection {
        match code {
            1 => Protection::Ovp,
            2 => Protection::Ocp,
            3 => Protection::Opp,
            4 => Protection::Otp,
            5 => Protection::Lvp,
            6 => Protection::Rep,
            _ => Protection::None,
        }
    }
}

/// The checksum of a frame: register, length and payload, modulo 256.
pub fn checksum(register: u8, payload: &[u8]) -> u8 {
    payload
        .iter()
        .fold(register.wrapping_add(payload.len() as u8), |s, b| {
            s.wrapping_add(*b)
        })
}

/// A host frame. Payloads are at most 255 bytes; every command here is short.
pub fn frame(kind: u8, register: u8, payload: &[u8]) -> Vec<u8> {
    assert!(
        payload.len() <= 255,
        "frame payload is {} bytes, the length byte holds 255",
        payload.len()
    );
    let mut f = Vec::with_capacity(payload.len() + 5);
    f.extend_from_slice(&[HOST, kind, register, payload.len() as u8]);
    f.extend_from_slice(payload);
    f.push(checksum(register, payload));
    f
}

/// Starts the session; the device reports nothing before it.
pub fn open_session() -> Vec<u8> {
    frame(kind::SESSION, 0, &[1])
}

/// Ends the session.
pub fn close_session() -> Vec<u8> {
    frame(kind::SESSION, 0, &[0])
}

/// Tells the device the serial speed in use. `None` for a speed it does not know.
pub fn set_baud(rate: u32) -> Option<Vec<u8>> {
    let code = BAUD_RATES.iter().position(|r| *r == rate)? as u8 + 1;
    Some(frame(kind::BAUD, 0, &[code]))
}

/// Asks for one register, or the whole state with [`reg::STATUS`].
pub fn read(register: u8) -> Vec<u8> {
    frame(kind::READ, register, &[0])
}

pub fn write_f32(register: u8, value: f32) -> Vec<u8> {
    frame(kind::WRITE, register, &value.to_le_bytes())
}

pub fn write_u8(register: u8, value: u8) -> Vec<u8> {
    frame(kind::WRITE, register, &[value])
}

pub fn set_voltage(volts: f32) -> Vec<u8> {
    write_f32(reg::SET_VOLTAGE, volts)
}

pub fn set_current(amps: f32) -> Vec<u8> {
    write_f32(reg::SET_CURRENT, amps)
}

pub fn set_output(on: bool) -> Vec<u8> {
    write_u8(reg::OUTPUT_ENABLE, u8::from(on))
}

/// Counting of charge (Ah) and energy (Wh).
pub fn set_metering(on: bool) -> Vec<u8> {
    write_u8(reg::METERING, u8::from(on))
}

pub fn set_brightness(level: u8) -> Vec<u8> {
    write_u8(reg::BRIGHTNESS, level)
}

pub fn set_limit(limit: Limit, value: f32) -> Vec<u8> {
    write_f32(limit.register(), value)
}

/// The register of memory `slot` (1..=6), voltage or current. A slot outside
/// 1..=6 is clamped into range, so the register can never wrap.
pub fn memory_register(slot: u8, volts: bool) -> u8 {
    let slot = slot.clamp(1, 6);
    reg::MEMORY + (slot - 1) * 2 + u8::from(!volts)
}

/// Stores voltage and current in memory `slot` (1..=6): two frames.
pub fn set_memory(slot: u8, volts: f32, amps: f32) -> Vec<u8> {
    let mut f = write_f32(memory_register(slot, true), volts);
    f.extend(write_f32(memory_register(slot, false), amps));
    f
}

/// Restarts the device into its firmware update mode (a USB drive).
pub fn enter_update_mode() -> Vec<u8> {
    frame(kind::UPDATE, 0, &[1])
}

#[cfg(test)]
mod tests;
