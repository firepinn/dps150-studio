// SPDX-License-Identifier: GPL-3.0-only
//! The DPS-150 as a program sees it: the link, the values it reports, and the
//! commands, sweeps and sequences that drive it. No UI here; its owner calls
//! [`Device::tick`] regularly (the window does it every frame) and reads the
//! state.
//!
//! Connecting opens a session and asks for the device's full status. The
//! device counts as online only once that status has arrived, so every
//! setpoint the app shows or sends back comes from the device itself.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use dps150_protocol::{self as proto, Decoder, Report, Status};
use serde::{Deserialize, Serialize};

pub use dps150_protocol::{Limit, Protection as Trip};

use crate::Waker;
use crate::serial::Serial;

/// Trace points kept (hours at the device's reporting rate).
const TRACE_CAP: usize = 200_000;

/// Rows a recording may hold: a spreadsheet takes 1,048,576 with the header.
pub const RECORD_CAP: usize = 1_000_000;

/// How often, and how long, to ask for the status while connecting.
const PROBE_EVERY: Duration = Duration::from_millis(700);
const PROBE_GIVE_UP: Duration = Duration::from_millis(2500);

/// The shortest time a sweep or sequence step holds.
pub const MIN_STEP_TIME: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    Offline,
    /// Port open, status asked `sent` times.
    Probing {
        sent: u8,
        next: Instant,
        since: Instant,
    },
    Online,
}

/// The five protection limits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Limits(pub [f32; 5]);

impl Limits {
    pub fn get(&self, l: Limit) -> f32 {
        self.0[l.index()]
    }

    fn set(&mut self, l: Limit, v: f32) {
        self.0[l.index()] = v;
    }
}

/// Everything the device reports.
#[derive(Clone, Debug)]
pub struct Readings {
    pub input_v: f32,
    pub set_v: f32,
    pub set_a: f32,
    pub out_v: f32,
    pub out_a: f32,
    pub out_w: f32,
    pub temp_c: f32,
    pub presets: [(f32, f32); 6],
    pub limits: Limits,
    pub limit_max: Limits,
    pub brightness: u8,
    pub metering: bool,
    pub amp_hours: f32,
    pub watt_hours: f32,
    pub output: bool,
    pub trip: Trip,
    /// Constant voltage (true) or constant current regulation.
    pub cv: bool,
    pub model: Option<String>,
    pub hardware: Option<String>,
    pub firmware: Option<String>,
    pub max_v: f32,
    pub max_a: f32,
}

impl Default for Readings {
    fn default() -> Self {
        Readings {
            input_v: 0.0,
            set_v: 0.0,
            set_a: 0.0,
            out_v: 0.0,
            out_a: 0.0,
            out_w: 0.0,
            temp_c: 0.0,
            presets: [(0.0, 0.0); 6],
            limits: Limits::default(),
            limit_max: Limits::default(),
            brightness: 10,
            metering: false,
            amp_hours: 0.0,
            watt_hours: 0.0,
            output: false,
            trip: Trip::None,
            cv: true,
            model: None,
            hardware: None,
            firmware: None,
            // The DPS-150's rating, until the device reports its own.
            max_v: 30.0,
            max_a: 5.1,
        }
    }
}

/// Things worth telling the user once.
#[derive(Clone, Debug, PartialEq)]
pub enum Notice {
    Connected,
    ConnectFailed,
    PortLost,
    Tripped(Trip),
    TripCleared,
    SweepDone,
    SequenceDone,
    RecordingFull,
}

/// One point of the trace (seconds since the first point).
#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub t: f64,
    pub v: f32,
    pub a: f32,
}

/// A recorded row for the spreadsheet.
#[derive(Clone, Debug)]
pub struct Record {
    pub time: chrono::DateTime<chrono::Local>,
    pub v: f32,
    pub a: f32,
    pub output: bool,
    pub cv: bool,
    pub trip: Trip,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SweepPlan {
    /// The other quantity, held while sweeping.
    pub hold: f32,
    pub start: f32,
    pub stop: f32,
    pub step: f32,
    /// Seconds per step.
    pub dwell: f32,
}

#[derive(Clone, Debug)]
pub struct SweepRun {
    pub volts: bool,
    pub start: f32,
    pub stop: f32,
    /// Signed: towards `stop`.
    step: f32,
    /// Steps taken; the value is `start + taken * step`, capped at `stop`.
    taken: u32,
    pub value: f32,
    pub dwell: Duration,
    pub next: Instant,
}

/// One step of a sequence.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub v: f32,
    pub a: f32,
    /// Seconds to hold.
    pub secs: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SeqState {
    Idle,
    Running { next: Instant },
    Paused { left: Duration },
}

/// A sequence run: `loops` passes over steps `from..=to` (1-based).
#[derive(Clone, Debug)]
pub struct SeqRun {
    pub state: SeqState,
    pub loops: u32,
    pub from: usize,
    pub to: usize,
    /// The pass (1-based) and the step applied last (1-based), if any. Manual
    /// stepping keeps its place here between steps.
    pub pass: u32,
    pub row: Option<usize>,
}

impl Default for SeqRun {
    fn default() -> Self {
        SeqRun {
            state: SeqState::Idle,
            loops: 1,
            from: 1,
            to: 1,
            pass: 0,
            row: None,
        }
    }
}

pub struct Device {
    serial: Serial,
    decoder: Decoder,
    pub link: Link,
    pub r: Readings,
    pub notices: VecDeque<Notice>,
    pub trace: Vec<Sample>,
    trace_start: Option<Instant>,
    pub recording: bool,
    pub records: Vec<Record>,
    pub sweep: Option<SweepRun>,
    pub seq: SeqRun,
    /// Output readings and full statuses received since connecting, so a
    /// reader can wait for fresh values.
    pub output_reports: u64,
    pub status_reports: u64,
    last_second: Instant,
}

impl Device {
    /// `wake` is called from the serial reader thread when bytes arrive.
    pub fn new(wake: Option<Waker>) -> Device {
        let mut serial = Serial::new();
        if let Some(w) = wake {
            serial.set_waker(w);
        }
        Device {
            serial,
            decoder: Decoder::new(),
            link: Link::Offline,
            r: Readings::default(),
            notices: VecDeque::new(),
            trace: Vec::new(),
            trace_start: None,
            recording: false,
            records: Vec::new(),
            sweep: None,
            seq: SeqRun::default(),
            output_reports: 0,
            status_reports: 0,
            last_second: Instant::now(),
        }
    }

    pub fn ports() -> Vec<String> {
        Serial::port_names()
    }

    /// Connected, and the device's status is known.
    pub fn online(&self) -> bool {
        self.link == Link::Online && self.serial.is_open()
    }

    pub fn port_name(&self) -> &str {
        &self.serial.port_name
    }

    // ------------------------------------------------------------- link

    /// Opens the port, starts the session and asks for the device's status.
    pub fn connect(&mut self, port: &str, baud: u32) {
        self.disconnect();
        if self.serial.open(port, baud).is_err() {
            self.notices.push_back(Notice::ConnectFailed);
            return;
        }
        self.decoder = Decoder::new();
        self.r = Readings::default();
        self.output_reports = 0;
        self.status_reports = 0;
        self.serial.send(&proto::open_session());
        if let Some(f) = proto::set_baud(baud) {
            self.serial.send(&f);
        }
        let now = Instant::now();
        self.link = Link::Probing {
            sent: 0,
            next: now,
            since: now,
        };
    }

    /// Ends the session and closes the port. The output stays as it is.
    pub fn disconnect(&mut self) {
        self.stop_sweep();
        self.stop_sequence();
        if self.serial.is_open() {
            self.serial.send(&proto::close_session());
        }
        self.serial.close();
        self.link = Link::Offline;
        self.r.output = false;
        self.r.trip = Trip::None;
        self.r.cv = true;
    }

    // ------------------------------------------------------------- commands

    /// Sends a voltage setpoint, clamped to what the device accepts. Ignored
    /// offline and for values that are not numbers.
    pub fn set_voltage(&mut self, v: f32) {
        if !self.online() || !v.is_finite() {
            return;
        }
        let v = v.clamp(0.0, self.r.max_v);
        self.r.set_v = v;
        self.serial.send(&proto::set_voltage(v));
    }

    /// As [`Device::set_voltage`], for the current limit.
    pub fn set_current(&mut self, a: f32) {
        if !self.online() || !a.is_finite() {
            return;
        }
        let a = a.clamp(0.0, self.r.max_a);
        self.r.set_a = a;
        self.serial.send(&proto::set_current(a));
    }

    /// Switches the output. The device keeps its own setpoints; none are sent.
    pub fn set_output(&mut self, on: bool) {
        if !self.online() {
            return;
        }
        self.serial.send(&proto::set_output(on));
        self.r.output = on;
    }

    pub fn set_metering(&mut self, on: bool) {
        if self.online() {
            self.serial.send(&proto::set_metering(on));
            self.r.metering = on;
        }
    }

    /// Screen brightness, 1..=14.
    pub fn set_brightness(&mut self, level: u8) {
        let level = level.clamp(1, 14);
        if self.online() && level != self.r.brightness {
            self.r.brightness = level;
            self.serial.send(&proto::set_brightness(level));
        }
    }

    pub fn set_limit(&mut self, which: Limit, v: f32) {
        if !self.online() || !v.is_finite() {
            return;
        }
        let max = self.r.limit_max.get(which);
        let v = if max > 0.0 {
            v.clamp(0.0, max)
        } else {
            v.max(0.0)
        };
        self.r.limits.set(which, v);
        self.serial.send(&proto::set_limit(which, v));
        self.serial.send(&proto::read(proto::reg::STATUS));
    }

    /// Stores memory `id` (1..=6) in the device.
    pub fn store_preset(&mut self, id: usize, v: f32, a: f32) {
        if !self.online() || !(1..=6).contains(&id) || !v.is_finite() || !a.is_finite() {
            return;
        }
        let (v, a) = (v.clamp(0.0, self.r.max_v), a.clamp(0.0, self.r.max_a));
        self.r.presets[id - 1] = (v, a);
        self.serial.send(&proto::set_memory(id as u8, v, a));
        self.serial.send(&proto::read(proto::reg::STATUS));
    }

    /// Makes memory `id` (1..=6) the output setpoints.
    pub fn recall_preset(&mut self, id: usize) {
        if let Some(&(v, a)) = self.r.presets.get(id.wrapping_sub(1)) {
            self.set_voltage(v);
            self.set_current(a);
        }
    }

    /// Asks the device for its full status again.
    pub fn request_status(&mut self) {
        if self.online() {
            self.serial.send(&proto::read(proto::reg::STATUS));
        }
    }

    /// A sweep or sequence is running (or paused) and drives the setpoints.
    pub fn busy(&self) -> bool {
        self.sweep.is_some() || self.seq.state != SeqState::Idle
    }

    /// Restarts the device into its USB-drive firmware update mode.
    pub fn enter_update_mode(&mut self) {
        if self.online() {
            self.serial.send(&proto::enter_update_mode());
        }
    }

    // ------------------------------------------------------------- trace

    pub fn clear_trace(&mut self) {
        self.trace.clear();
        self.trace_start = None;
        self.records.clear();
    }

    pub fn set_recording(&mut self, on: bool) {
        if on && !self.recording {
            self.records.clear();
        }
        self.recording = on;
    }

    // ------------------------------------------------------------- sweep

    /// Whether a sweep plan can run: finite values, a step above zero.
    pub fn sweep_valid(plan: &SweepPlan) -> bool {
        [plan.hold, plan.start, plan.stop, plan.step, plan.dwell]
            .iter()
            .all(|v| v.is_finite())
            && plan.step > 0.0
            && plan.dwell >= 0.0
    }

    /// Steps voltage (or current) from `start` to `stop`, holding the other,
    /// and switches the output on.
    pub fn start_sweep(&mut self, volts: bool, plan: SweepPlan) {
        if !self.online()
            || self.sweep.is_some()
            || self.seq.state != SeqState::Idle
            || !Self::sweep_valid(&plan)
        {
            return;
        }
        let max = if volts { self.r.max_v } else { self.r.max_a };
        let (start, stop) = (plan.start.clamp(0.0, max), plan.stop.clamp(0.0, max));
        let step = if stop >= start { plan.step } else { -plan.step };
        if volts {
            self.set_current(plan.hold);
            self.set_voltage(start);
        } else {
            self.set_voltage(plan.hold);
            self.set_current(start);
        }
        if !self.r.output {
            self.set_output(true);
        }
        let dwell = Duration::from_secs_f32(plan.dwell).max(MIN_STEP_TIME);
        self.sweep = Some(SweepRun {
            volts,
            start,
            stop,
            step,
            taken: 0,
            value: start,
            dwell,
            next: Instant::now() + dwell,
        });
    }

    pub fn stop_sweep(&mut self) {
        self.sweep = None;
    }

    fn run_sweep(&mut self, now: Instant) {
        let Some(mut s) = self.sweep.take() else {
            return;
        };
        if s.next > now {
            self.sweep = Some(s);
            return;
        }
        if !self.online() || s.value == s.stop {
            self.notices.push_back(Notice::SweepDone);
            return;
        }
        s.taken += 1;
        let v = s.start + s.taken as f32 * s.step;
        s.value = if (s.step > 0.0 && v >= s.stop) || (s.step < 0.0 && v <= s.stop) {
            s.stop
        } else {
            v
        };
        if s.volts {
            self.set_voltage(s.value);
        } else {
            self.set_current(s.value);
        }
        s.next = now + s.dwell;
        self.sweep = Some(s);
    }

    // ------------------------------------------------------------- sequence

    /// Whether steps `from..=to` (1-based) of `steps` can run `loops` times.
    pub fn sequence_valid(steps: &[Step], loops: u32, from: usize, to: usize) -> bool {
        loops > 0
            && from >= 1
            && from <= to
            && to <= steps.len()
            && steps[from - 1..to]
                .iter()
                .all(|s| s.v.is_finite() && s.a.is_finite() && s.secs.is_finite())
    }

    /// Runs steps `from..=to` (1-based) `loops` times, each for its own time,
    /// and switches the output on.
    pub fn start_sequence(&mut self, steps: &[Step], loops: u32, from: usize, to: usize) {
        if !self.online()
            || self.sweep.is_some()
            || self.seq.state != SeqState::Idle
            || !Self::sequence_valid(steps, loops, from, to)
        {
            return;
        }
        self.seq = SeqRun {
            state: SeqState::Running {
                next: Instant::now(),
            },
            loops,
            from,
            to,
            pass: 1,
            row: None,
        };
        // The first step's setpoints go out before the output comes on.
        self.run_sequence(steps, Instant::now());
        if !self.r.output {
            self.set_output(true);
        }
    }

    pub fn pause_sequence(&mut self) {
        if let SeqState::Running { next } = self.seq.state {
            self.seq.state = SeqState::Paused {
                left: next.saturating_duration_since(Instant::now()),
            };
        }
    }

    pub fn resume_sequence(&mut self) {
        if let SeqState::Paused { left } = self.seq.state {
            self.seq.state = SeqState::Running {
                next: Instant::now() + left,
            };
        }
    }

    pub fn stop_sequence(&mut self) {
        self.seq.state = SeqState::Idle;
        self.seq.row = None;
        self.seq.pass = 0;
    }

    /// Manual mode: applies the next step of the range, wrapping to its start
    /// and counting passes (back to pass 1 after the last).
    pub fn step_sequence(&mut self, steps: &[Step], loops: u32, from: usize, to: usize) {
        if !self.online()
            || self.sweep.is_some()
            || matches!(self.seq.state, SeqState::Running { .. })
            || !Self::sequence_valid(steps, loops, from, to)
        {
            return;
        }
        let in_range = self.seq.row.filter(|r| (from..=to).contains(r));
        let (pass, row) = match in_range {
            None => (1, from),
            Some(r) if r < to => (self.seq.pass.clamp(1, loops), r + 1),
            Some(_) => (self.seq.pass % loops + 1, from),
        };
        self.seq.loops = loops;
        self.seq.from = from;
        self.seq.to = to;
        self.seq.pass = pass;
        self.seq.row = Some(row);
        self.apply_step(steps[row - 1]);
        if !self.r.output {
            self.set_output(true);
        }
    }

    fn apply_step(&mut self, s: Step) {
        self.set_voltage(s.v);
        self.set_current(s.a);
    }

    /// Advances a running sequence; the caller passes the current table.
    pub fn run_sequence(&mut self, steps: &[Step], now: Instant) {
        let SeqState::Running { next } = self.seq.state else {
            return;
        };
        if next > now {
            return;
        }
        if !self.online() {
            self.stop_sequence();
            return;
        }
        let row = match self.seq.row {
            None => self.seq.from,
            Some(r) if r < self.seq.to => r + 1,
            Some(_) => {
                if self.seq.pass >= self.seq.loops {
                    self.stop_sequence();
                    self.notices.push_back(Notice::SequenceDone);
                    return;
                }
                self.seq.pass += 1;
                self.seq.from
            }
        };
        let Some(step) = steps.get(row.wrapping_sub(1)).copied() else {
            self.stop_sequence();
            return;
        };
        self.apply_step(step);
        self.seq.row = Some(row);
        let hold = Duration::try_from_secs_f32(step.secs)
            .unwrap_or_default()
            .max(MIN_STEP_TIME);
        self.seq.state = SeqState::Running { next: now + hold };
    }

    // ------------------------------------------------------------- ticking

    /// Reads the port, runs the timers. Call every frame.
    pub fn tick(&mut self, steps: &[Step]) {
        let now = Instant::now();
        for chunk in self.serial.received() {
            for report in self.decoder.push(&chunk) {
                self.receive(report, now);
            }
        }
        match self.link {
            Link::Probing { sent, next, since } => {
                if !self.serial.is_open() || now.duration_since(since) >= PROBE_GIVE_UP {
                    self.serial.close();
                    self.link = Link::Offline;
                    self.notices.push_back(Notice::ConnectFailed);
                } else if next <= now {
                    self.serial.send(&proto::read(proto::reg::STATUS));
                    self.link = Link::Probing {
                        sent: sent.saturating_add(1),
                        next: now + PROBE_EVERY,
                        since,
                    };
                }
            }
            Link::Online if !self.serial.is_open() => {
                self.disconnect();
                self.notices.push_back(Notice::PortLost);
            }
            _ => {}
        }
        if now.duration_since(self.last_second) >= Duration::from_secs(1) {
            self.last_second = now;
            if self.link == Link::Online {
                for (missing, register) in [
                    (self.r.model.is_none(), proto::reg::MODEL),
                    (self.r.hardware.is_none(), proto::reg::HARDWARE),
                    (self.r.firmware.is_none(), proto::reg::FIRMWARE),
                ] {
                    if missing {
                        self.serial.send(&proto::read(register));
                    }
                }
            }
        }
        self.run_sweep(now);
        self.run_sequence(steps, now);
    }

    /// When the next timer is due, for the repaint scheduler.
    pub fn next_wakeup(&self) -> Duration {
        let now = Instant::now();
        let mut d = Duration::from_secs(1).saturating_sub(now.duration_since(self.last_second));
        if let Link::Probing { next, .. } = self.link {
            d = d
                .min(next.saturating_duration_since(now))
                .min(Duration::from_millis(100));
        }
        if let Some(s) = &self.sweep {
            d = d.min(s.next.saturating_duration_since(now));
        }
        if let SeqState::Running { next } = self.seq.state {
            d = d.min(next.saturating_duration_since(now));
        }
        d.max(Duration::from_millis(5))
    }

    fn receive(&mut self, report: Report, now: Instant) {
        let r = &mut self.r;
        match report {
            Report::Status(s) => self.status(&s, now),
            Report::InputVoltage(v) => r.input_v = v,
            Report::Output(v, a, w) => {
                (r.out_v, r.out_a, r.out_w) = (v, a, w);
                self.output_reports += 1;
                self.sample(v, a, now);
            }
            Report::Temperature(t) => r.temp_c = t,
            Report::SetVoltage(v) => r.set_v = v,
            Report::SetCurrent(a) => r.set_a = a,
            Report::AmpHours(v) => r.amp_hours = v,
            Report::WattHours(v) => r.watt_hours = v,
            Report::OutputOn(on) => r.output = on,
            Report::Protection(p) => self.protection(p),
            Report::ConstantVoltage(cv) => r.cv = cv,
            Report::Model(s) => r.model = Some(s),
            Report::Hardware(s) => r.hardware = Some(s),
            Report::Firmware(s) => r.firmware = Some(s),
            Report::MaxVoltage(v) => r.max_v = v,
            Report::MaxCurrent(a) => r.max_a = a,
            Report::Other { .. } => {}
        }
    }

    fn status(&mut self, s: &Status, now: Instant) {
        let r = &mut self.r;
        r.input_v = s.input_voltage;
        r.set_v = s.set_voltage;
        r.set_a = s.set_current;
        r.out_v = s.output_voltage;
        r.out_a = s.output_current;
        r.out_w = s.output_power;
        r.temp_c = s.temperature;
        r.presets = s.memories;
        r.limits = Limits(s.limits);
        r.limit_max = Limits(s.limit_max);
        r.brightness = s.brightness.clamp(1, 14);
        r.metering = s.metering;
        r.amp_hours = s.amp_hours;
        r.watt_hours = s.watt_hours;
        r.output = s.output_on;
        r.cv = s.constant_voltage;
        if s.max_voltage.is_finite() && s.max_voltage > 0.0 {
            r.max_v = s.max_voltage;
        }
        if s.max_current.is_finite() && s.max_current > 0.0 {
            r.max_a = s.max_current;
        }
        self.protection(s.protection);
        self.status_reports += 1;
        if matches!(self.link, Link::Probing { .. }) {
            self.link = Link::Online;
            self.notices.push_back(Notice::Connected);
            for register in [
                proto::reg::MODEL,
                proto::reg::HARDWARE,
                proto::reg::FIRMWARE,
            ] {
                self.serial.send(&proto::read(register));
            }
        }
        self.sample(s.output_voltage, s.output_current, now);
    }

    fn protection(&mut self, t: Trip) {
        if t != self.r.trip {
            self.notices.push_back(if t == Trip::None {
                Notice::TripCleared
            } else {
                Notice::Tripped(t)
            });
            if t != Trip::None {
                self.stop_sweep();
                self.stop_sequence();
            }
        }
        self.r.trip = t;
    }

    /// The trace follows the output while it is on.
    fn sample(&mut self, v: f32, a: f32, now: Instant) {
        if !self.r.output {
            return;
        }
        let start = *self.trace_start.get_or_insert(now);
        if self.trace.len() >= TRACE_CAP {
            self.trace.drain(..TRACE_CAP / 10);
        }
        self.trace.push(Sample {
            t: now.duration_since(start).as_secs_f64(),
            v,
            a,
        });
        if self.recording {
            if self.records.len() >= RECORD_CAP {
                self.recording = false;
                self.notices.push_back(Notice::RecordingFull);
                return;
            }
            self.records.push(Record {
                time: chrono::Local::now(),
                v,
                a,
                output: self.r.output,
                cv: self.r.cv,
                trip: self.r.trip,
            });
        }
    }
}
