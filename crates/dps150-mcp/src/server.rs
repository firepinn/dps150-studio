// SPDX-License-Identifier: GPL-3.0-only
//! The MCP tools.
//!
//! Simple tools map onto one [`Request`]. Measuring, logging, sweeps and
//! sequences are built here from those requests, so they behave the same
//! through DPS150 Studio and directly. A sweep or sequence runs on a task of
//! its own: if the request is cancelled or the client goes away, it still
//! switches the output off when asked to.

use std::sync::Arc;
use std::time::Duration;

use dps150_device::control::{LimitName, LinkState, Mode, Reply, Request, Snapshot, TripName};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::model::{Implementation, ProgressNotificationParam, ServerCapabilities, ServerConfig};
use rmcp::service::{NotificationContext, RequestContext};
use rmcp::{RoleServer, ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio::time::{Instant, sleep};
use tokio_util::sync::CancellationToken;

use crate::bench::{Bench, Via};

/// How long a connection may take before the device has sent its status.
const CONNECT_WITHIN: Duration = Duration::from_secs(4);
/// How often the state is read while waiting for something.
const POLL: Duration = Duration::from_millis(25);
/// The longest a reading may take to arrive (the device sends several a second).
const READING_WITHIN: Duration = Duration::from_secs(3);
/// Limits on one call, so a mistaken request does not hold the device for hours.
const MAX_POINTS: usize = 1000;
const MAX_RUN: Duration = Duration::from_secs(60 * 60);
const MAX_LOG: Duration = Duration::from_secs(10 * 60);
const MAX_LOG_SAMPLES: usize = 5000;
const MIN_DWELL_MS: u32 = 100;

const INSTRUCTIONS: &str = "\
Controls a FNIRSI DPS-150 bench power supply (up to about 30 V and 5 A, limited \
by its input voltage). Values are in volts, amperes, watts, seconds and °C.

The output powers real hardware. Before switching it on, or raising a setpoint \
while it is on, make sure the person knows what is connected and agrees to \
the voltage and current. Set the current to the lowest value the load needs: \
with the output on, the device holds the voltage (CV mode) unless the load \
would draw more than the current setpoint, then it holds the current (CC \
mode) and the voltage drops.

The tools connect by themselves when one DPS-150 is attached. If DPS150 Studio \
is open, commands go through its window, so the person sees them. sweep and \
run_sequence switch the output on and, unless told otherwise, off again at the \
end. A protection trip (OVP, OCP, OPP, OTP, LVP, REP) switches the output off \
and stops a sweep or sequence; it is reported in protection_trip.";

#[derive(Clone)]
pub struct Config {
    /// The port to connect to when none is named.
    pub port: Option<String>,
    pub baud: u32,
    /// Setpoints above these are refused, whatever the device accepts.
    pub max_volts: Option<f32>,
    pub max_amps: Option<f32>,
    /// Only the tools that read.
    pub read_only: bool,
}

#[derive(Clone)]
pub struct Dps150 {
    bench: Arc<Bench>,
    cfg: Arc<Config>,
    /// Held by whatever changes the device, so a sweep is not disturbed.
    control: Arc<Mutex<()>>,
    tool_router: ToolRouter<Dps150>,
}

/// The tools that change something, hidden with `--read-only`.
pub const CONTROL_TOOLS: [&str; 11] = [
    "connect",
    "disconnect",
    "set_setpoints",
    "set_output",
    "set_protection_limit",
    "recall_memory",
    "store_memory",
    "set_metering",
    "set_brightness",
    "sweep",
    "run_sequence",
];

// ------------------------------------------------------------------ results

/// A tool result whose numbers read as the device's: the device works in
/// 32-bit floats, and JSON would show 1.2 as 1.2000000476837158.
pub struct Tidy<T>(pub T);

impl<T: Serialize> Serialize for Tidy<T> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut v = serde_json::to_value(&self.0).map_err(serde::ser::Error::custom)?;
        tidy(&mut v);
        v.serialize(s)
    }
}

impl<T: JsonSchema> JsonSchema for Tidy<T> {
    fn inline_schema() -> bool {
        T::inline_schema()
    }

    fn schema_name() -> std::borrow::Cow<'static, str> {
        T::schema_name()
    }

    fn schema_id() -> std::borrow::Cow<'static, str> {
        T::schema_id()
    }

    fn json_schema(g: &mut schemars::SchemaGenerator) -> schemars::Schema {
        T::json_schema(g)
    }
}

/// Writes each number that is exactly a 32-bit float in that float's
/// shortest form.
fn tidy(v: &mut serde_json::Value) {
    use serde_json::Value;
    match v {
        Value::Number(n) if !n.is_i64() && !n.is_u64() => {
            if let Some(x) = n.as_f64() {
                let f = x as f32;
                if f64::from(f) == x
                    && let Some(short) = f
                        .to_string()
                        .parse::<f64>()
                        .ok()
                        .and_then(serde_json::Number::from_f64)
                {
                    *n = short;
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(tidy),
        Value::Object(o) => o.values_mut().for_each(tidy),
        _ => {}
    }
}

#[derive(Serialize, JsonSchema)]
pub struct Status {
    /// How the server reaches the device: through DPS150 Studio, or directly.
    pub via: Via,
    #[serde(flatten)]
    pub device: Snapshot,
}

#[derive(Serialize, JsonSchema)]
pub struct Ports {
    /// Serial ports present on this computer.
    pub ports: Vec<String>,
    /// The port in use, if connected.
    pub connected_port: Option<String>,
    pub via: Via,
}

#[derive(Serialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
pub struct Stats {
    pub mean: f32,
    pub min: f32,
    pub max: f32,
}

impl Stats {
    fn of(values: impl IntoIterator<Item = f32>) -> Option<Stats> {
        let mut n = 0u32;
        let (mut sum, mut min, mut max) = (0.0f64, f32::INFINITY, f32::NEG_INFINITY);
        for v in values {
            n += 1;
            sum += f64::from(v);
            min = min.min(v);
            max = max.max(v);
        }
        (n > 0).then(|| Stats {
            mean: (sum / f64::from(n)) as f32,
            min,
            max,
        })
    }
}

#[derive(Serialize, JsonSchema)]
pub struct Measurement {
    /// Readings taken; each is a fresh one from the device.
    pub samples: usize,
    pub volts: Stats,
    pub amps: Stats,
    pub watts: Stats,
    pub mode: Mode,
    pub output_on: bool,
    pub protection_trip: TripName,
    pub set_volts: f32,
    pub set_amps: f32,
}

#[derive(Serialize, JsonSchema)]
pub struct LogSample {
    /// Seconds since the first sample.
    pub t: f32,
    pub volts: f32,
    pub amps: f32,
    pub watts: f32,
    pub mode: Mode,
    pub output_on: bool,
}

#[derive(Serialize, JsonSchema)]
pub struct Log {
    pub samples: Vec<LogSample>,
    pub volts: Option<Stats>,
    pub amps: Option<Stats>,
    pub watts: Option<Stats>,
    /// Charge and energy counted during the log, if metering is on.
    pub amp_hours: f32,
    pub watt_hours: f32,
    /// Why the log ended early, if it did.
    pub stopped_because: Option<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct Point {
    /// Pass (1-based) of a sequence; 1 for a sweep.
    pub pass: u32,
    /// Step (1-based) of the sweep or sequence.
    pub step: usize,
    pub set_volts: f32,
    pub set_amps: f32,
    /// Measured at the end of the step.
    pub volts: f32,
    pub amps: f32,
    pub watts: f32,
    pub mode: Mode,
}

#[derive(Serialize, JsonSchema)]
pub struct Run {
    pub points: Vec<Point>,
    /// Every step ran.
    pub completed: bool,
    /// Why the run ended early: a protection trip, a lost connection, a
    /// cancelled request.
    pub stopped_because: Option<String>,
    pub output_on_at_end: bool,
    pub protection_trip: TripName,
}

// ------------------------------------------------------------------ params

#[derive(Deserialize, JsonSchema)]
pub struct ConnectParams {
    /// Serial port, such as /dev/ttyACM0 or COM3. Default: the server's
    /// --port, or the only port present.
    pub port: Option<String>,
    /// Serial speed. Default 115200.
    pub baud: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SetpointParams {
    /// Output voltage setpoint, volts.
    pub volts: Option<f32>,
    /// Current limit, amperes.
    pub amps: Option<f32>,
}

#[derive(Deserialize, JsonSchema)]
pub struct OutputParams {
    /// true switches the output on, false off.
    pub on: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct LimitParams {
    pub limit: LimitName,
    /// In the limit's unit: V for ovp and lvp, A for ocp, W for opp, °C for otp.
    pub value: f32,
}

#[derive(Deserialize, JsonSchema)]
pub struct SlotParams {
    /// Memory 1..=6 (M1 to M6).
    pub slot: u8,
}

#[derive(Deserialize, JsonSchema)]
pub struct StoreParams {
    /// Memory 1..=6 (M1 to M6).
    pub slot: u8,
    pub volts: f32,
    pub amps: f32,
}

#[derive(Deserialize, JsonSchema)]
pub struct OnParams {
    pub on: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct BrightnessParams {
    /// 1..=14.
    pub level: u8,
}

#[derive(Deserialize, JsonSchema)]
pub struct MeasureParams {
    /// Fresh readings to average, 1..=50. Default 3.
    pub samples: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
pub struct LogParams {
    /// How long to log, seconds (at most 600).
    pub seconds: f32,
    /// Time between samples, milliseconds (at least 50). Default 500.
    pub interval_ms: Option<u32>,
}

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Quantity {
    Voltage,
    Current,
}

#[derive(Deserialize, JsonSchema)]
pub struct SweepParams {
    /// What to step: the voltage setpoint or the current setpoint.
    pub quantity: Quantity,
    /// First and last value, in V or A. The sweep goes down if stop < start.
    pub start: f32,
    pub stop: f32,
    /// Size of each step, above zero.
    pub step: f32,
    /// The other setpoint, held during the sweep: the current limit when
    /// sweeping voltage, the voltage when sweeping current.
    pub hold: f32,
    /// How long each step holds before it is measured, milliseconds (at
    /// least 100). Default 500.
    pub dwell_ms: Option<u32>,
    /// Switch the output off at the end, also after an error or a
    /// cancellation. Default true.
    pub off_when_done: Option<bool>,
}

#[derive(Deserialize, JsonSchema, Clone, Copy)]
pub struct SeqStep {
    pub volts: f32,
    pub amps: f32,
    /// How long the step holds, seconds (at least 0.1).
    pub seconds: f32,
}

#[derive(Deserialize, JsonSchema)]
pub struct SequenceParams {
    /// The steps, applied in order.
    pub steps: Vec<SeqStep>,
    /// Passes over the steps. Default 1.
    pub loops: Option<u32>,
    /// Switch the output off at the end, also after an error or a
    /// cancellation. Default true.
    pub off_when_done: Option<bool>,
}

// ------------------------------------------------------------------ server

type Out<T> = Result<Json<Tidy<T>>, String>;

impl Dps150 {
    pub fn new(bench: Bench, cfg: Config) -> Dps150 {
        let mut tool_router = Self::tool_router();
        if cfg.read_only {
            for name in CONTROL_TOOLS {
                tool_router.remove_route(name);
            }
        }
        Dps150 {
            bench: Arc::new(bench),
            cfg: Arc::new(cfg),
            control: Arc::new(Mutex::new(())),
            tool_router,
        }
    }

    async fn request(&self, r: Request) -> Result<(Snapshot, Via), String> {
        match self.bench.call(r).await? {
            (Reply::State(s), via) => Ok((*s, via)),
            (Reply::Error(e), _) => Err(e),
            (Reply::Ports(_), _) => Err("unexpected answer: a port list".into()),
        }
    }

    async fn state(&self) -> Result<Snapshot, String> {
        Ok(self.request(Request::State).await?.0)
    }

    async fn status(&self, r: Request) -> Out<Status> {
        let (device, via) = self.request(r).await?;
        Ok(Json(Tidy(Status { via, device })))
    }

    /// The right to change the device, while no sweep or sequence runs here.
    fn take_control(&self) -> Result<OwnedMutexGuard<()>, String> {
        if self.cfg.read_only {
            return Err("this server is read-only (--read-only)".into());
        }
        self.control.clone().try_lock_owned().map_err(|_| {
            "a sweep or sequence is running; wait for it to end or cancel it".to_owned()
        })
    }

    /// Refuses setpoints above the ceilings the server was started with.
    fn within_ceilings(&self, volts: Option<f32>, amps: Option<f32>) -> Result<(), String> {
        if let (Some(v), Some(max)) = (volts, self.cfg.max_volts)
            && v > max
        {
            return Err(format!(
                "{v} V is above the {max} V this server is allowed to set (--max-volts)"
            ));
        }
        if let (Some(a), Some(max)) = (amps, self.cfg.max_amps)
            && a > max
        {
            return Err(format!(
                "{a} A is above the {max} A this server is allowed to set (--max-amps)"
            ));
        }
        Ok(())
    }

    async fn ports(&self) -> Result<Vec<String>, String> {
        match self.bench.call(Request::Ports).await? {
            (Reply::Ports(p), _) => Ok(p),
            (Reply::Error(e), _) => Err(e),
            (Reply::State(_), _) => Err("unexpected answer: a state".into()),
        }
    }

    /// Connects to `port` (or the default one) and waits for the device.
    async fn connect_to(
        &self,
        port: Option<String>,
        baud: Option<u32>,
    ) -> Result<Snapshot, String> {
        let port = match port.or_else(|| self.cfg.port.clone()) {
            Some(p) => p,
            None => {
                let ports = self.ports().await?;
                match ports.as_slice() {
                    [one] => one.clone(),
                    [] => {
                        return Err(
                            "no serial port found; is the DPS-150 plugged in and switched on?"
                                .into(),
                        );
                    }
                    _ => {
                        return Err(format!(
                            "several serial ports are present; call connect with one of: {}",
                            ports.join(", ")
                        ));
                    }
                }
            }
        };
        let baud = baud.unwrap_or(self.cfg.baud);
        self.request(Request::Connect {
            port: port.clone(),
            baud,
        })
        .await?;
        let end = Instant::now() + CONNECT_WITHIN;
        loop {
            let s = self.state().await?;
            match s.link {
                LinkState::Online => return Ok(s),
                LinkState::Offline => {
                    return Err(format!(
                        "no DPS-150 answered on {port} at {baud} baud; check the port and that the device is on"
                    ));
                }
                LinkState::Connecting if Instant::now() >= end => {
                    return Err(format!("no DPS-150 answered on {port} at {baud} baud"));
                }
                LinkState::Connecting => sleep(POLL).await,
            }
        }
    }

    /// The state of a connected device, connecting first if need be.
    async fn online(&self) -> Result<Snapshot, String> {
        let s = self.state().await?;
        match s.link {
            LinkState::Online => Ok(s),
            LinkState::Connecting => self.connect_to(s.port, None).await,
            LinkState::Offline => self.connect_to(None, None).await,
        }
    }

    /// Waits until `n` output readings newer than `after` have arrived.
    async fn readings_after(&self, after: u64, n: u64) -> Result<Snapshot, String> {
        let end = Instant::now() + READING_WITHIN * u32::try_from(n).unwrap_or(u32::MAX).max(1);
        loop {
            let s = self.state().await?;
            if s.link != LinkState::Online {
                return Err("the device was disconnected".into());
            }
            if s.output_reports >= after + n {
                return Ok(s);
            }
            if Instant::now() >= end {
                return Err("the device sent no readings".into());
            }
            sleep(POLL).await;
        }
    }

    async fn set(&self, volts: Option<f32>, amps: Option<f32>) -> Result<Snapshot, String> {
        self.within_ceilings(volts, amps)?;
        let mut last = None;
        // The current first: a lower limit then guards the new voltage.
        if let Some(a) = amps {
            last = Some(self.request(Request::SetCurrent { amps: a }).await?.0);
        }
        if let Some(v) = volts {
            last = Some(self.request(Request::SetVoltage { volts: v }).await?.0);
        }
        last.ok_or_else(|| "give volts, amps or both".to_owned())
    }
}

/// Sends a progress notification when the client asked for them.
async fn progress(ctx: &RequestContext<RoleServer>, done: usize, total: usize, msg: String) {
    if let Some(token) = ctx.meta.get_progress_token() {
        let _ = ctx
            .peer
            .notify_progress(
                ProgressNotificationParam::new(token, done as f64)
                    .with_total(total as f64)
                    .with_message(msg),
            )
            .await;
    }
}

/// Sleeps, or returns false when cancelled first.
async fn hold(ct: &CancellationToken, d: Duration) -> bool {
    tokio::select! {
        () = sleep(d) => true,
        () = ct.cancelled() => false,
    }
}

fn point(s: &Snapshot, pass: u32, step: usize) -> Point {
    Point {
        pass,
        step,
        set_volts: s.set_volts,
        set_amps: s.set_amps,
        volts: s.output_volts,
        amps: s.output_amps,
        watts: s.output_watts,
        mode: s.mode,
    }
}

/// The values from `start` to `stop` in steps of `step`, ending on `stop`.
fn sweep_values(start: f32, stop: f32, step: f32) -> Result<Vec<f32>, String> {
    if !(start.is_finite() && stop.is_finite() && step.is_finite()) {
        return Err("start, stop and step must be numbers".into());
    }
    if step <= 0.0 {
        return Err("step must be above zero".into());
    }
    let n = ((stop - start).abs() / step).ceil();
    if n + 1.0 > MAX_POINTS as f32 {
        return Err(format!(
            "that is {} steps; at most {MAX_POINTS} fit in one sweep",
            n + 1.0
        ));
    }
    let dir = if stop >= start { 1.0 } else { -1.0 };
    let mut v: Vec<f32> = (0..n as usize)
        .map(|i| start + dir * step * i as f32)
        .collect();
    v.push(stop);
    Ok(v)
}

#[tool_router]
impl Dps150 {
    /// Lists the serial ports on this computer, and the one in use.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn list_ports(&self) -> Result<Json<Tidy<Ports>>, String> {
        let ports = self.ports().await?;
        let (s, via) = self.request(Request::State).await?;
        Ok(Json(Tidy(Ports {
            ports,
            connected_port: s.port,
            via,
        })))
    }

    /// Everything the device reports: setpoints, measured output, CV/CC mode,
    /// output state, protection trip, limits, memories, input voltage,
    /// temperature, charge and energy, and the device's versions. Connects
    /// first if one DPS-150 is attached and nothing is connected.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn get_status(&self) -> Result<Json<Tidy<Status>>, String> {
        let s = self.state().await?;
        if s.link == LinkState::Offline
            && (self.cfg.port.is_some() || self.ports().await.is_ok_and(|p| p.len() == 1))
        {
            // Connecting changes nothing on the device; a failure shows as
            // the offline state.
            let _ = self.connect_to(None, None).await;
        }
        self.status(Request::State).await
    }

    /// Measures the output: waits for fresh readings and gives their mean,
    /// minimum and maximum.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn measure(
        &self,
        Parameters(p): Parameters<MeasureParams>,
    ) -> Result<Json<Tidy<Measurement>>, String> {
        let n = p.samples.unwrap_or(3);
        if !(1..=50).contains(&n) {
            return Err("samples must be 1..=50".into());
        }
        let start = self.online().await?;
        let mut after = start.output_reports;
        let mut got = Vec::new();
        for _ in 0..n {
            let s = self.readings_after(after, 1).await?;
            after = s.output_reports;
            got.push(s);
        }
        let last = got.last().cloned().unwrap_or(start);
        let stats = |f: fn(&Snapshot) -> f32| {
            Stats::of(got.iter().map(f)).unwrap_or(Stats {
                mean: 0.0,
                min: 0.0,
                max: 0.0,
            })
        };
        Ok(Json(Tidy(Measurement {
            samples: got.len(),
            volts: stats(|s| s.output_volts),
            amps: stats(|s| s.output_amps),
            watts: stats(|s| s.output_watts),
            mode: last.mode,
            output_on: last.output_on,
            protection_trip: last.protection_trip,
            set_volts: last.set_volts,
            set_amps: last.set_amps,
        })))
    }

    /// Logs the output over time: one sample every interval for the given
    /// seconds, with mean, minimum and maximum. Cancelling returns what was
    /// logged so far.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn log_readings(
        &self,
        Parameters(p): Parameters<LogParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<Json<Tidy<Log>>, String> {
        let interval = Duration::from_millis(u64::from(p.interval_ms.unwrap_or(500)));
        if interval < Duration::from_millis(50) {
            return Err("interval_ms must be at least 50".into());
        }
        let Ok(total) = Duration::try_from_secs_f32(p.seconds) else {
            return Err("seconds must be a positive number".into());
        };
        if total > MAX_LOG {
            return Err(format!("at most {} seconds per call", MAX_LOG.as_secs()));
        }
        let count = (total.as_secs_f64() / interval.as_secs_f64()).floor() as usize + 1;
        if count > MAX_LOG_SAMPLES {
            return Err(format!(
                "that is {count} samples; at most {MAX_LOG_SAMPLES} fit in one call (use a longer interval)"
            ));
        }
        let first = self.online().await?;
        let t0 = Instant::now();
        let mut samples = Vec::with_capacity(count);
        let mut last = first.clone();
        let mut stopped_because = None;
        for i in 0..count {
            if i > 0
                && !hold(
                    &ctx.ct,
                    (t0 + interval * i as u32).saturating_duration_since(Instant::now()),
                )
                .await
            {
                stopped_because = Some("cancelled".into());
                break;
            }
            let s = match self.state().await {
                Ok(s) if s.link == LinkState::Online => s,
                Ok(_) => {
                    stopped_because = Some("the device was disconnected".into());
                    break;
                }
                Err(e) => {
                    stopped_because = Some(e);
                    break;
                }
            };
            samples.push(LogSample {
                t: t0.elapsed().as_secs_f32(),
                volts: s.output_volts,
                amps: s.output_amps,
                watts: s.output_watts,
                mode: s.mode,
                output_on: s.output_on,
            });
            last = s;
            if i % 10 == 0 {
                progress(&ctx, i + 1, count, format!("{} of {count} samples", i + 1)).await;
            }
        }
        Ok(Json(Tidy(Log {
            volts: Stats::of(samples.iter().map(|s| s.volts)),
            amps: Stats::of(samples.iter().map(|s| s.amps)),
            watts: Stats::of(samples.iter().map(|s| s.watts)),
            samples,
            amp_hours: last.amp_hours - first.amp_hours,
            watt_hours: last.watt_hours - first.watt_hours,
            stopped_because,
        })))
    }

    /// Connects to the DPS-150 and waits until it has reported its state. The
    /// other tools connect by themselves when one DPS-150 is attached; use
    /// this to choose the port when there are several.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn connect(
        &self,
        Parameters(p): Parameters<ConnectParams>,
    ) -> Result<Json<Tidy<Status>>, String> {
        let _c = self.take_control()?;
        self.connect_to(p.port, p.baud).await?;
        self.status(Request::State).await
    }

    /// Closes the connection, so another program (such as DPS150 Studio) can
    /// open the port. The output stays as it is.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn disconnect(&self) -> Result<Json<Tidy<Status>>, String> {
        let _c = self.take_control()?;
        self.status(Request::Disconnect).await
    }

    /// Sets the output voltage and/or the current limit. With the output on,
    /// the change reaches the load at once.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn set_setpoints(
        &self,
        Parameters(p): Parameters<SetpointParams>,
    ) -> Result<Json<Tidy<Status>>, String> {
        let _c = self.take_control()?;
        self.online().await?;
        self.set(p.volts, p.amps).await?;
        self.status(Request::State).await
    }

    /// Switches the output on or off. Switching on powers the load with the
    /// current setpoints and clears a protection trip.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn set_output(
        &self,
        Parameters(p): Parameters<OutputParams>,
    ) -> Result<Json<Tidy<Status>>, String> {
        let _c = self.take_control()?;
        let s = self.online().await?;
        if p.on {
            self.within_ceilings(Some(s.set_volts), Some(s.set_amps))?;
        }
        self.request(Request::SetOutput { on: p.on }).await?;
        // Let the device confirm, so the answer shows its own view.
        let _ = self.readings_after(s.output_reports, 2).await;
        self.status(Request::State).await
    }

    /// Sets a protection limit: the device switches its output off when it is
    /// passed. ovp: over-voltage (V), ocp: over-current (A), opp: over-power
    /// (W), otp: over-temperature (°C), lvp: input under-voltage (V).
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn set_protection_limit(
        &self,
        Parameters(p): Parameters<LimitParams>,
    ) -> Result<Json<Tidy<Status>>, String> {
        let _c = self.take_control()?;
        self.online().await?;
        self.status(Request::SetLimit {
            limit: p.limit,
            value: p.value,
        })
        .await
    }

    /// Makes memory M1..M6 the output setpoints.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn recall_memory(
        &self,
        Parameters(p): Parameters<SlotParams>,
    ) -> Result<Json<Tidy<Status>>, String> {
        let _c = self.take_control()?;
        let s = self.online().await?;
        let Some(m) = s.memories.iter().find(|m| m.slot == p.slot) else {
            return Err(format!("memory {} does not exist; they are 1..=6", p.slot));
        };
        self.set(Some(m.volts), Some(m.amps)).await?;
        self.status(Request::State).await
    }

    /// Stores a voltage and current in memory M1..M6, replacing what is there.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn store_memory(
        &self,
        Parameters(p): Parameters<StoreParams>,
    ) -> Result<Json<Tidy<Status>>, String> {
        let _c = self.take_control()?;
        self.online().await?;
        self.status(Request::StoreMemory {
            slot: p.slot,
            volts: p.volts,
            amps: p.amps,
        })
        .await
    }

    /// Switches the counting of charge (Ah) and energy (Wh) on or off.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn set_metering(
        &self,
        Parameters(p): Parameters<OnParams>,
    ) -> Result<Json<Tidy<Status>>, String> {
        let _c = self.take_control()?;
        self.online().await?;
        self.status(Request::SetMetering { on: p.on }).await
    }

    /// Sets the brightness of the device's screen, 1..=14.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn set_brightness(
        &self,
        Parameters(p): Parameters<BrightnessParams>,
    ) -> Result<Json<Tidy<Status>>, String> {
        let _c = self.take_control()?;
        self.online().await?;
        self.status(Request::SetBrightness { level: p.level }).await
    }

    /// Steps the voltage or the current setpoint from start to stop, holding
    /// the other, and measures the output at the end of each step: for
    /// I-V curves, LED and diode characteristics, regulator tests. Switches
    /// the output on; switches it off at the end unless off_when_done is
    /// false. A protection trip or a cancellation ends it early, with the
    /// points measured so far.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = false,
        open_world_hint = false
    ))]
    async fn sweep(
        &self,
        Parameters(p): Parameters<SweepParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<Json<Tidy<Run>>, String> {
        let control = self.take_control()?;
        let values = sweep_values(p.start, p.stop, p.step)?;
        let dwell = p.dwell_ms.unwrap_or(500);
        if dwell < MIN_DWELL_MS {
            return Err(format!("dwell_ms must be at least {MIN_DWELL_MS}"));
        }
        let dwell = Duration::from_millis(u64::from(dwell));
        if dwell * values.len() as u32 > MAX_RUN {
            return Err(format!(
                "that takes over {} minutes; split it up",
                MAX_RUN.as_secs() / 60
            ));
        }
        let volts = p.quantity == Quantity::Voltage;
        let top = values.iter().copied().fold(0.0f32, f32::max);
        let (vmax, amax) = if volts { (top, p.hold) } else { (p.hold, top) };
        self.within_ceilings(Some(vmax), Some(amax))?;
        let s = self.online().await?;
        // Ranges the device itself refuses, before anything changes.
        if vmax > s.max_volts || amax > s.max_amps {
            return Err(format!(
                "the sweep needs up to {vmax} V and {amax} A; the device accepts up to {} V and {} A now",
                s.max_volts, s.max_amps
            ));
        }
        let steps: Vec<(f32, f32)> = values
            .iter()
            .map(|&v| if volts { (v, p.hold) } else { (p.hold, v) })
            .collect();
        let me = self.clone();
        let off = p.off_when_done.unwrap_or(true);
        let what = if volts { "V" } else { "A" };
        tokio::spawn(async move {
            let _control = control;
            let times = vec![dwell; steps.len()];
            me.run_steps(&steps, 1, times, off, &ctx, what, volts).await
        })
        .await
        .map_err(|e| format!("internal error: {e}"))?
        .map(|r| Json(Tidy(r)))
    }

    /// Runs a list of voltage/current steps, each for its own time, one or
    /// more passes, and measures the output at the end of each step. Switches
    /// the output on; switches it off at the end unless off_when_done is
    /// false. A protection trip or a cancellation ends it early.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = false,
        open_world_hint = false
    ))]
    async fn run_sequence(
        &self,
        Parameters(p): Parameters<SequenceParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<Json<Tidy<Run>>, String> {
        let control = self.take_control()?;
        let loops = p.loops.unwrap_or(1);
        if p.steps.is_empty() || loops == 0 {
            return Err("give at least one step and one loop".into());
        }
        if p.steps.len() * loops as usize > MAX_POINTS {
            return Err(format!(
                "at most {MAX_POINTS} steps (steps × loops) fit in one call"
            ));
        }
        let mut total = Duration::ZERO;
        let mut times = Vec::with_capacity(p.steps.len());
        for (i, s) in p.steps.iter().enumerate() {
            let t = Duration::try_from_secs_f32(s.seconds)
                .map_err(|_| format!("step {}: seconds must be a positive number", i + 1))?;
            if t < Duration::from_millis(u64::from(MIN_DWELL_MS)) {
                return Err(format!("step {}: seconds must be at least 0.1", i + 1));
            }
            self.within_ceilings(Some(s.volts), Some(s.amps))
                .map_err(|e| format!("step {}: {e}", i + 1))?;
            total += t;
            times.push(t);
        }
        if total * loops > MAX_RUN {
            return Err(format!(
                "that takes over {} minutes; split it up",
                MAX_RUN.as_secs() / 60
            ));
        }
        let s = self.online().await?;
        if let Some((i, st)) = p
            .steps
            .iter()
            .enumerate()
            .find(|(_, st)| st.volts > s.max_volts || st.amps > s.max_amps)
        {
            return Err(format!(
                "step {}: {} V, {} A; the device accepts up to {} V and {} A now",
                i + 1,
                st.volts,
                st.amps,
                s.max_volts,
                s.max_amps
            ));
        }
        let steps: Vec<(f32, f32)> = p.steps.iter().map(|s| (s.volts, s.amps)).collect();
        let me = self.clone();
        let off = p.off_when_done.unwrap_or(true);
        tokio::spawn(async move {
            let _control = control;
            me.run_steps(&steps, loops, times, off, &ctx, "", true)
                .await
        })
        .await
        .map_err(|e| format!("internal error: {e}"))?
        .map(|r| Json(Tidy(r)))
    }
}

/// Why the output went off during a run.
fn switched_off(t: TripName) -> String {
    match t {
        TripName::None => "the output was switched off".to_owned(),
        t => format!("protection trip ({})", format!("{t:?}").to_uppercase()),
    }
}

impl Dps150 {
    /// Applies `steps` (volts, amps) `loops` times, holding each for its
    /// time, measuring at its end. The output comes on after the first
    /// setpoints and, with `off`, goes off at the end whatever happened.
    #[allow(clippy::too_many_arguments)]
    async fn run_steps(
        &self,
        steps: &[(f32, f32)],
        loops: u32,
        times: Vec<Duration>,
        off: bool,
        ctx: &RequestContext<RoleServer>,
        unit: &str,
        volts_swept: bool,
    ) -> Result<Run, String> {
        let total = steps.len() * loops as usize;
        let mut points = Vec::with_capacity(total);
        let mut stopped_because = None;
        'passes: for pass in 1..=loops {
            for (i, (&(v, a), &t)) in steps.iter().zip(&times).enumerate() {
                if ctx.ct.is_cancelled() {
                    stopped_because = Some("cancelled".into());
                    break 'passes;
                }
                let applied = async {
                    self.set(Some(v), Some(a)).await?;
                    let s = self.state().await?;
                    if !s.output_on {
                        if !points.is_empty() {
                            return Err(switched_off(s.protection_trip));
                        }
                        self.request(Request::SetOutput { on: true }).await?;
                    }
                    Ok::<(), String>(())
                }
                .await;
                if let Err(e) = applied {
                    stopped_because = Some(e);
                    break 'passes;
                }
                if !hold(&ctx.ct, t).await {
                    stopped_because = Some("cancelled".into());
                    break 'passes;
                }
                let s = match self.state().await {
                    Ok(s) => s,
                    Err(e) => {
                        stopped_because = Some(e);
                        break 'passes;
                    }
                };
                let s = match self.readings_after(s.output_reports, 1).await {
                    Ok(s) => s,
                    Err(e) => {
                        stopped_because = Some(e);
                        break 'passes;
                    }
                };
                if s.protection_trip != TripName::None || !s.output_on {
                    stopped_because = Some(switched_off(s.protection_trip));
                    points.push(point(&s, pass, i + 1));
                    break 'passes;
                }
                points.push(point(&s, pass, i + 1));
                let value = if volts_swept { v } else { a };
                progress(
                    ctx,
                    points.len(),
                    total,
                    format!("step {} of {total}: {value} {unit}", points.len()),
                )
                .await;
            }
        }
        if off {
            // Also after an error: try even if the state could not be read.
            let _ = self.request(Request::SetOutput { on: false }).await;
        }
        let end = self.state().await.ok();
        Ok(Run {
            completed: stopped_because.is_none() && points.len() == total,
            stopped_because,
            output_on_at_end: end.as_ref().is_some_and(|s| s.output_on),
            protection_trip: end.map_or(TripName::None, |s| s.protection_trip),
            points,
        })
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Dps150 {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(
                Implementation::new("dps150-studio", env!("CARGO_PKG_VERSION"))
                    .with_title("FNIRSI DPS-150 bench power supply")
                    .with_website_url("https://github.com/firepinn/dps150-studio"),
            )
            .with_instructions(INSTRUCTIONS)
    }

    async fn on_initialized(&self, ctx: NotificationContext<RoleServer>) {
        if let Some(info) = ctx.peer.peer_info() {
            let c = &info.client_info;
            self.bench.set_client(c.title.as_deref().unwrap_or(&c.name));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_as_the_device_reports_them() {
        let v = serde_json::to_value(Tidy(serde_json::json!({
            "a": 1.2f32,
            "b": [0.1f32, 30.0f32, 7u64],
            "c": 0.1f64,
        })))
        .unwrap();
        assert_eq!(v.to_string(), r#"{"a":1.2,"b":[0.1,30.0,7],"c":0.1}"#);
    }

    #[test]
    fn sweep_values_end_on_their_stop() {
        assert_eq!(sweep_values(1.0, 2.0, 0.4).unwrap(), [1.0, 1.4, 1.8, 2.0]);
        assert_eq!(sweep_values(2.0, 1.0, 0.5).unwrap(), [2.0, 1.5, 1.0]);
        assert_eq!(sweep_values(3.0, 3.0, 1.0).unwrap(), [3.0]);
        assert!(sweep_values(0.0, 1.0, 0.0).is_err());
        assert!(sweep_values(0.0, f32::NAN, 0.1).is_err());
        assert!(sweep_values(0.0, 30.0, 0.001).is_err());
    }
}
