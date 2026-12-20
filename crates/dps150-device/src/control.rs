// SPDX-License-Identifier: GPL-3.0-only
//! What other programs may ask of a [`Device`], and what they get back.
//!
//! A request is one JSON object with an `op` field, such as
//! `{"op":"set_voltage","volts":5.0}`; every answer but the port list is the
//! device's state after the request. Unlike the window's own controls, which
//! clamp what is typed, a request with a value the device does not accept is
//! refused with a reason, so the program that sent it knows what happened.

use serde::{Deserialize, Serialize};

use crate::{Device, Limit, Link, Trip};

/// The version of the requests and answers; [`crate::endpoint`] tells it to
/// each client.
pub const PROTOCOL: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// The serial ports present.
    Ports,
    /// Opens `port` and starts a session; the link is `connecting` until the
    /// device has sent its status.
    Connect {
        port: String,
        baud: u32,
    },
    /// Ends the session and closes the port; the output stays as it is.
    Disconnect,
    /// The state as last reported.
    State,
    /// Asks the device for its full status again.
    Refresh,
    SetVoltage {
        volts: f32,
    },
    SetCurrent {
        amps: f32,
    },
    SetOutput {
        on: bool,
    },
    SetLimit {
        limit: LimitName,
        value: f32,
    },
    /// Screen brightness, 1..=14.
    SetBrightness {
        level: u8,
    },
    /// Counting of charge (Ah) and energy (Wh).
    SetMetering {
        on: bool,
    },
    /// Stores a voltage and current in memory `slot` (1..=6).
    StoreMemory {
        slot: u8,
        volts: f32,
        amps: f32,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    Ports(Vec<String>),
    State(Box<Snapshot>),
    Error(String),
}

/// The protection limits by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum LimitName {
    /// Over-voltage protection, volts.
    Ovp,
    /// Over-current protection, amperes.
    Ocp,
    /// Over-power protection, watts.
    Opp,
    /// Over-temperature protection, °C.
    Otp,
    /// Input under-voltage protection, volts.
    Lvp,
}

impl LimitName {
    pub fn limit(self) -> Limit {
        match self {
            LimitName::Ovp => Limit::Ovp,
            LimitName::Ocp => Limit::Ocp,
            LimitName::Opp => Limit::Opp,
            LimitName::Otp => Limit::Otp,
            LimitName::Lvp => Limit::Lvp,
        }
    }

    fn unit(self) -> &'static str {
        match self {
            LimitName::Ovp | LimitName::Lvp => "V",
            LimitName::Ocp => "A",
            LimitName::Opp => "W",
            LimitName::Otp => "°C",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum LinkState {
    Offline,
    /// The port is open; the device's status has not arrived yet.
    Connecting,
    Online,
}

/// How the output is regulated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Constant voltage: the load draws less than the current setpoint.
    Cv,
    /// Constant current: the current setpoint limits the output.
    Cc,
}

/// Why the device switched its output off.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum TripName {
    None,
    Ovp,
    Ocp,
    Opp,
    Otp,
    Lvp,
    /// Reverse connection.
    Rep,
}

impl From<Trip> for TripName {
    fn from(t: Trip) -> TripName {
        match t {
            Trip::None => TripName::None,
            Trip::Ovp => TripName::Ovp,
            Trip::Ocp => TripName::Ocp,
            Trip::Opp => TripName::Opp,
            Trip::Otp => TripName::Otp,
            Trip::Lvp => TripName::Lvp,
            Trip::Rep => TripName::Rep,
        }
    }
}

/// The five protection limits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct LimitValues {
    pub ovp_volts: f32,
    pub ocp_amps: f32,
    pub opp_watts: f32,
    pub otp_celsius: f32,
    pub lvp_volts: f32,
}

impl From<crate::Limits> for LimitValues {
    fn from(l: crate::Limits) -> LimitValues {
        LimitValues {
            ovp_volts: l.get(Limit::Ovp),
            ocp_amps: l.get(Limit::Ocp),
            opp_watts: l.get(Limit::Opp),
            otp_celsius: l.get(Limit::Otp),
            lvp_volts: l.get(Limit::Lvp),
        }
    }
}

/// One of the six memories.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct Memory {
    /// 1..=6, M1 to M6 on the device.
    pub slot: u8,
    pub volts: f32,
    pub amps: f32,
}

/// The device as last reported. Values are those of the device itself; a
/// setpoint just sent shows until the device reports its own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct Snapshot {
    pub link: LinkState,
    /// The serial port in use, if any.
    pub port: Option<String>,
    /// A sweep or sequence of DPS150 Studio drives the setpoints; changes are
    /// refused until it ends.
    pub studio_run_active: bool,
    pub output_on: bool,
    pub mode: Mode,
    /// Set when a protection switched the output off.
    pub protection_trip: TripName,
    pub set_volts: f32,
    pub set_amps: f32,
    pub output_volts: f32,
    pub output_amps: f32,
    pub output_watts: f32,
    pub input_volts: f32,
    pub temperature_celsius: f32,
    /// The highest settable voltage and current; they follow the input.
    pub max_volts: f32,
    pub max_amps: f32,
    pub limits: LimitValues,
    /// The highest value each limit accepts.
    pub limit_max: LimitValues,
    pub memories: Vec<Memory>,
    /// Screen brightness, 1..=14.
    pub brightness: u8,
    /// Charge and energy counting is on.
    pub metering: bool,
    pub amp_hours: f32,
    pub watt_hours: f32,
    pub model: Option<String>,
    pub hardware: Option<String>,
    pub firmware: Option<String>,
    /// Output readings and full statuses received since connecting: a reader
    /// waits for these to grow to know a value is fresh.
    pub output_reports: u64,
    pub status_reports: u64,
}

impl Snapshot {
    pub fn of(d: &Device) -> Snapshot {
        let r = &d.r;
        let link = match d.link {
            Link::Online if d.online() => LinkState::Online,
            Link::Online | Link::Offline => LinkState::Offline,
            Link::Probing { .. } => LinkState::Connecting,
        };
        Snapshot {
            link,
            port: (link != LinkState::Offline).then(|| d.port_name().to_owned()),
            studio_run_active: d.busy(),
            output_on: r.output,
            mode: if r.cv { Mode::Cv } else { Mode::Cc },
            protection_trip: r.trip.into(),
            set_volts: r.set_v,
            set_amps: r.set_a,
            output_volts: r.out_v,
            output_amps: r.out_a,
            output_watts: r.out_w,
            input_volts: r.input_v,
            temperature_celsius: r.temp_c,
            max_volts: r.max_v,
            max_amps: r.max_a,
            limits: r.limits.into(),
            limit_max: r.limit_max.into(),
            memories: (1..=6)
                .zip(r.presets)
                .map(|(slot, (volts, amps))| Memory { slot, volts, amps })
                .collect(),
            brightness: r.brightness,
            metering: r.metering,
            amp_hours: r.amp_hours,
            watt_hours: r.watt_hours,
            model: r.model.clone(),
            hardware: r.hardware.clone(),
            firmware: r.firmware.clone(),
            output_reports: d.output_reports,
            status_reports: d.status_reports,
        }
    }
}

/// Carries out `request` on `d`.
pub fn handle(d: &mut Device, request: Request) -> Reply {
    match apply(d, request) {
        Ok(Some(reply)) => reply,
        Ok(None) => Reply::State(Box::new(Snapshot::of(d))),
        Err(e) => Reply::Error(e),
    }
}

fn apply(d: &mut Device, request: Request) -> Result<Option<Reply>, String> {
    match request {
        Request::Ports => return Ok(Some(Reply::Ports(Device::ports()))),
        Request::State => {}
        Request::Connect { port, baud } => {
            if port.trim().is_empty() {
                return Err("no port given".into());
            }
            if !dps150_protocol::BAUD_RATES.contains(&baud) {
                return Err(format!(
                    "{baud} baud is not a speed the DPS-150 knows; use one of {:?}",
                    dps150_protocol::BAUD_RATES
                ));
            }
            let same = d.link != Link::Offline && d.port_name() == port;
            if !same {
                if d.busy() {
                    return Err(busy());
                }
                d.connect(&port, baud);
                if d.link == Link::Offline {
                    return Err(format!("cannot open {port}"));
                }
            }
        }
        Request::Disconnect => d.disconnect(),
        Request::Refresh => {
            online(d)?;
            d.request_status();
        }
        Request::SetVoltage { volts } => {
            writable(d)?;
            in_range("voltage", volts, d.r.max_v, "V")?;
            d.set_voltage(volts);
        }
        Request::SetCurrent { amps } => {
            writable(d)?;
            in_range("current", amps, d.r.max_a, "A")?;
            d.set_current(amps);
        }
        Request::SetOutput { on } => {
            writable(d)?;
            d.set_output(on);
        }
        Request::SetLimit { limit, value } => {
            writable(d)?;
            let max = d.r.limit_max.get(limit.limit());
            let what = format!("{} limit", format!("{limit:?}").to_uppercase());
            if max > 0.0 {
                in_range(&what, value, max, limit.unit())?;
            } else {
                in_range(&what, value, f32::INFINITY, limit.unit())?;
            }
            d.set_limit(limit.limit(), value);
        }
        Request::SetBrightness { level } => {
            online(d)?;
            if !(1..=14).contains(&level) {
                return Err(format!("brightness {level} is outside 1..=14"));
            }
            d.set_brightness(level);
        }
        Request::SetMetering { on } => {
            online(d)?;
            d.set_metering(on);
        }
        Request::StoreMemory { slot, volts, amps } => {
            writable(d)?;
            if !(1..=6).contains(&slot) {
                return Err(format!("memory {slot} does not exist; they are 1..=6"));
            }
            in_range("voltage", volts, d.r.max_v, "V")?;
            in_range("current", amps, d.r.max_a, "A")?;
            d.store_preset(usize::from(slot), volts, amps);
        }
    }
    Ok(None)
}

fn online(d: &Device) -> Result<(), String> {
    match d.link {
        _ if d.online() => Ok(()),
        Link::Probing { .. } => Err("the device is still connecting".into()),
        _ => Err("no device is connected".into()),
    }
}

/// Online, and no sweep or sequence of the device's owner drives it.
fn writable(d: &Device) -> Result<(), String> {
    online(d)?;
    if d.busy() {
        return Err(busy());
    }
    Ok(())
}

fn busy() -> String {
    "a sweep or sequence started in DPS150 Studio is running; stop it there first".into()
}

fn in_range(what: &str, v: f32, max: f32, unit: &str) -> Result<(), String> {
    if !v.is_finite() {
        Err(format!("the {what} must be a number"))
    } else if v < 0.0 {
        Err(format!("the {what} cannot be negative"))
    } else if v > max {
        Err(format!(
            "{v} {unit} is above the highest {what} the device accepts now, {max} {unit}"
        ))
    } else {
        Ok(())
    }
}
