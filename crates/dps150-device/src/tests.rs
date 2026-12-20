// SPDX-License-Identifier: GPL-3.0-only
//! The device layer and the control requests against a simulated DPS-150 on
//! a pseudo-terminal pair. A pseudo-terminal needs Unix.
#![cfg(unix)]

use std::io::Write;
use std::time::{Duration, Instant};

use dps150_protocol::{self as proto, reg};
use serialport::SerialPort;

use crate::testing::{connected, drain, floats, pump, read_bytes, reply};
use crate::{Device, Link, Notice, SeqState, Step, SweepPlan, Trip};

fn concat(frames: &[Vec<u8>]) -> Vec<u8> {
    frames.concat()
}

fn steps(list: &[(f32, f32, f32)]) -> Vec<Step> {
    list.iter()
        .map(|&(v, a, secs)| Step { v, a, secs })
        .collect()
}

#[test]
fn values_come_from_the_device_and_output_on_sends_no_setpoints() {
    let (mut d, mut sim, _slave) = connected();
    assert_eq!(
        (d.r.set_v, d.r.set_a),
        (3.3, 0.5),
        "the front panel's setpoints"
    );
    assert_eq!((d.r.max_v, d.r.max_a), (30.0, 5.1));
    assert_eq!(d.r.presets[5], (6.0, 0.5));

    let frames = concat(&[
        reply(reg::OUTPUT, &floats(&[5.0, 0.5, 2.5])),
        reply(reg::MODEL, b"DPS-150"),
        reply(reg::FIRMWARE, b"V1.2"),
        reply(reg::REGULATION, &[0]),
        reply(reg::INPUT_VOLTAGE, &floats(&[20.1])),
    ]);
    sim.write_all(&frames).unwrap();
    pump(&mut d, &[], |d| d.r.firmware.is_some() && d.r.input_v > 0.0);
    assert_eq!((d.r.out_v, d.r.out_a, d.r.out_w), (5.0, 0.5, 2.5));
    assert_eq!(d.r.model.as_deref(), Some("DPS-150"));
    assert!(!d.r.cv, "regulation 0 is constant current");
    assert!(d.trace.is_empty(), "no trace while the output is off");

    d.set_output(true);
    assert_eq!(drain(&mut sim, 150), proto::set_output(true));

    d.set_voltage(12.0);
    d.set_current(99.0);
    assert_eq!(d.r.set_a, d.r.max_a, "clamped to the device maximum");
    let expect = concat(&[proto::set_voltage(12.0), proto::set_current(5.1)]);
    assert_eq!(read_bytes(&mut sim, expect.len()), expect);

    d.set_recording(true);
    sim.write_all(&reply(reg::OUTPUT, &floats(&[11.9, 1.2, 14.3])))
        .unwrap();
    pump(&mut d, &[], |d| !d.trace.is_empty());
    assert_eq!(d.trace.last().map(|s| (s.v, s.a)), Some((11.9, 1.2)));
    assert_eq!(d.records.len(), 1);

    d.disconnect();
    assert_eq!(read_bytes(&mut sim, 6), proto::close_session());
    assert_eq!(d.link, Link::Offline);
}

#[test]
fn nothing_is_sent_until_the_status_arrives() {
    let (mut sim, port) = serialport::TTYPort::pair().expect("pty pair");
    sim.set_timeout(Duration::from_millis(50)).unwrap();
    let mut d = Device::new(None);
    d.connect(port.name().as_deref().unwrap(), 115_200);
    // A device that pushes readings but never answers the status request.
    sim.write_all(&reply(reg::OUTPUT, &floats(&[1.0, 0.1, 0.1])))
        .unwrap();
    d.tick(&[]);
    d.set_output(true);
    d.set_voltage(5.0);
    assert!(!d.online());
    let start = Instant::now();
    pump(&mut d, &[], |d| d.link == Link::Offline);
    assert!(start.elapsed() >= Duration::from_secs(2));
    assert_eq!(d.notices.back(), Some(&Notice::ConnectFailed));
    let sent = drain(&mut sim, 200);
    let ask = proto::read(reg::STATUS);
    let mut rest = sent.as_slice();
    for f in [proto::open_session(), proto::set_baud(115_200).unwrap()] {
        assert!(rest.starts_with(&f), "{sent:02X?}");
        rest = &rest[f.len()..];
    }
    assert!(rest.len() >= ask.len() * 3, "asked at least three times");
    assert!(
        rest.chunks(ask.len()).all(|c| c == ask),
        "only status requests: {rest:02X?}"
    );
}

#[test]
fn values_that_are_not_numbers_are_refused() {
    let (mut d, mut sim, _slave) = connected();
    for v in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        d.set_voltage(v);
        d.set_current(v);
        d.set_limit(crate::Limit::Ovp, v);
        d.store_preset(1, v, 1.0);
    }
    assert_eq!((d.r.set_v, d.r.set_a), (3.3, 0.5));
    assert!(drain(&mut sim, 150).is_empty());
}

#[test]
fn sweeps_need_a_step_and_end_on_their_stop() {
    let (mut d, mut sim, _slave) = connected();
    let plan = SweepPlan {
        hold: 1.0,
        start: 2.0,
        stop: 1.0,
        step: 0.0,
        dwell: 0.0,
    };
    d.start_sweep(true, plan);
    assert!(d.sweep.is_none(), "a zero step is refused");
    d.start_sweep(true, SweepPlan { step: -0.4, ..plan });
    assert!(d.sweep.is_none(), "a negative step is refused");
    d.start_sweep(
        true,
        SweepPlan {
            step: f32::NAN,
            ..plan
        },
    );
    assert!(d.sweep.is_none());
    assert!(drain(&mut sim, 100).is_empty());

    // Downwards from 2 V to 1 V in 0.4 V steps: 2.0, 1.6, 1.2, 1.0.
    let start = Instant::now();
    d.start_sweep(true, SweepPlan { step: 0.4, ..plan });
    assert!(d.sweep.is_some());
    pump(&mut d, &[], |d| d.sweep.is_none());
    assert!(
        start.elapsed() >= Duration::from_millis(300),
        "steps hold at least 100 ms"
    );
    assert_eq!(d.notices.back(), Some(&Notice::SweepDone));
    let expect = concat(&[
        proto::set_current(1.0),
        proto::set_voltage(2.0),
        proto::set_output(true),
        proto::set_voltage(1.6),
        proto::set_voltage(2.0 - 2.0 * 0.4),
        proto::set_voltage(1.0),
    ]);
    assert_eq!(read_bytes(&mut sim, expect.len()), expect);
}

#[test]
fn sequence_runs_its_passes_and_a_trip_stops_it() {
    let (mut d, mut sim, _slave) = connected();
    let table = steps(&[(1.0, 0.1, 0.0), (2.0, 0.2, 0.0), (3.0, 0.3, 0.0)]);
    let start = Instant::now();
    d.start_sequence(&table, 2, 1, 2);
    pump(&mut d, &table, |d| d.seq.state == SeqState::Idle);
    assert_eq!(d.notices.back(), Some(&Notice::SequenceDone));
    assert!(
        start.elapsed() >= Duration::from_millis(350),
        "zero-second steps still hold 100 ms each"
    );
    // The first step's setpoints go out before the output comes on.
    let mut expect = concat(&[
        proto::set_voltage(1.0),
        proto::set_current(0.1),
        proto::set_output(true),
    ]);
    for s in [table[1], table[0], table[1]] {
        expect.extend(proto::set_voltage(s.v));
        expect.extend(proto::set_current(s.a));
    }
    assert_eq!(read_bytes(&mut sim, expect.len()), expect);

    let slow = steps(&[(4.0, 0.4, 30.0)]);
    d.start_sequence(&slow, 1, 1, 1);
    d.tick(&slow);
    assert!(matches!(d.seq.state, SeqState::Running { .. }));
    sim.write_all(&reply(reg::PROTECTION, &[2])).unwrap();
    pump(&mut d, &slow, |d| d.r.trip != Trip::None);
    assert_eq!(d.r.trip, Trip::Ocp);
    assert_eq!(d.seq.state, SeqState::Idle);
    assert!(d.notices.contains(&Notice::Tripped(Trip::Ocp)));

    d.start_sequence(&slow, 1, 1, 2);
    assert_eq!(
        d.seq.state,
        SeqState::Idle,
        "a range past the table is refused"
    );
}

#[test]
fn manual_steps_wrap_and_count_passes() {
    let (mut d, _sim, _slave) = connected();
    let table = steps(&[(1.0, 1.0, 1.0), (2.0, 1.0, 1.0), (3.0, 1.0, 1.0)]);
    let mut seen = Vec::new();
    for _ in 0..5 {
        d.step_sequence(&table, 2, 2, 3);
        seen.push((d.seq.pass, d.seq.row, d.r.set_v));
    }
    assert_eq!(
        seen,
        [
            (1, Some(2), 2.0),
            (1, Some(3), 3.0),
            (2, Some(2), 2.0),
            (2, Some(3), 3.0),
            (1, Some(2), 2.0),
        ]
    );
}

// ------------------------------------------------------------------ control

use std::io::{BufRead, BufReader};
use std::net::TcpStream;
use std::path::PathBuf;

use crate::Headless;
use crate::client::Client;
use crate::control::{self, LimitName, LinkState, Reply, Request, Snapshot};
use crate::endpoint::{Endpoint, Event, read_discovery};
use crate::testing::Sim;

fn state(r: Reply) -> Snapshot {
    match r {
        Reply::State(s) => *s,
        other => panic!("expected a state, got {other:?}"),
    }
}

fn refused(r: Reply) -> String {
    match r {
        Reply::Error(e) => e,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// A discovery file in a fresh folder of its own.
fn scratch_file(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dps150-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir.join("control.json")
}

#[test]
fn requests_are_refused_with_a_reason() {
    let (mut d, mut sim, _slave) = connected();
    let e = refused(control::handle(&mut d, Request::SetVoltage { volts: 31.0 }));
    assert!(e.contains("30 V"), "{e}");
    let e = refused(control::handle(&mut d, Request::SetCurrent { amps: -1.0 }));
    assert!(e.contains("negative"), "{e}");
    let e = refused(control::handle(
        &mut d,
        Request::SetVoltage { volts: f32::NAN },
    ));
    assert!(e.contains("number"), "{e}");
    let e = refused(control::handle(
        &mut d,
        Request::SetLimit {
            limit: LimitName::Ocp,
            value: 6.0,
        },
    ));
    assert!(e.contains("OCP limit") && e.contains("5.2 A"), "{e}");
    let e = refused(control::handle(
        &mut d,
        Request::StoreMemory {
            slot: 7,
            volts: 1.0,
            amps: 1.0,
        },
    ));
    assert!(e.contains("1..=6"), "{e}");
    let e = refused(control::handle(&mut d, Request::SetBrightness { level: 0 }));
    assert!(e.contains("1..=14"), "{e}");
    assert!(drain(&mut sim, 150).is_empty(), "nothing refused is sent");

    // A sweep of the window's own holds the setpoints.
    d.start_sweep(
        true,
        SweepPlan {
            hold: 1.0,
            start: 1.0,
            stop: 2.0,
            step: 0.5,
            dwell: 10.0,
        },
    );
    let e = refused(control::handle(&mut d, Request::SetOutput { on: false }));
    assert!(e.contains("DPS150 Studio"), "{e}");
    assert!(state(control::handle(&mut d, Request::State)).studio_run_active);
    d.stop_sweep();
    // What starting the sweep sent.
    drain(&mut sim, 100);

    let s = state(control::handle(&mut d, Request::SetVoltage { volts: 12.5 }));
    assert_eq!(s.set_volts, 12.5);
    assert_eq!(read_bytes(&mut sim, 9), proto::set_voltage(12.5));

    let s = state(control::handle(&mut d, Request::Disconnect));
    assert_eq!(s.link, LinkState::Offline);
    let e = refused(control::handle(&mut d, Request::SetOutput { on: true }));
    assert!(e.contains("no device"), "{e}");
}

#[test]
fn a_headless_device_runs_by_itself() {
    let sim = Sim::start();
    let h = Headless::start();
    let s = state(h.call(Request::Connect {
        port: sim.port.clone(),
        baud: 115_200,
    }));
    assert_eq!(s.link, LinkState::Connecting);
    let end = std::time::Instant::now() + Duration::from_secs(3);
    let mut s = state(h.call(Request::State));
    while s.link != LinkState::Online && std::time::Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
        s = state(h.call(Request::State));
    }
    assert_eq!(s.link, LinkState::Online);
    state(h.call(Request::SetVoltage { volts: 5.0 }));
    state(h.call(Request::SetOutput { on: true }));
    let before = s.output_reports;
    std::thread::sleep(Duration::from_millis(300));
    let s = state(h.call(Request::State));
    assert!(s.output_reports > before + 2, "readings keep coming");
    assert!(s.output_on);
    assert!((s.output_volts - 5.0).abs() < 1e-3, "{}", s.output_volts);
    assert!((s.output_amps - 0.5).abs() < 1e-3, "{}", s.output_amps);
    assert_eq!(sim.state().set_v, 5.0);
}

#[test]
fn the_endpoint_needs_its_token_and_serves_on_the_owner_thread() {
    let file = scratch_file("endpoint");
    let endpoint = Endpoint::start(&file, "Test Studio", None).unwrap();
    let found = read_discovery(&file).unwrap();
    assert_eq!(found.port, endpoint.port());
    assert_eq!(found.token.len(), 64);
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "only its owner reads the token");
    }

    // A wrong token is turned away before any request.
    let mut s = TcpStream::connect(("127.0.0.1", found.port)).unwrap();
    s.write_all(b"{\"token\":\"nope\",\"client\":\"x\"}\n{\"op\":\"state\"}\n")
        .unwrap();
    let mut line = String::new();
    BufReader::new(&s).read_line(&mut line).unwrap();
    assert!(line.contains("wrong token"), "{line}");

    // The owner of the device answers while a client waits.
    let sim = Sim::start();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (flag, port) = (stop.clone(), sim.port.clone());
    let owner = std::thread::spawn(move || {
        let mut d = Device::new(None);
        let mut events = Vec::new();
        while !flag.load(std::sync::atomic::Ordering::SeqCst) {
            d.tick(&[]);
            events.extend(endpoint.serve(&mut d));
            std::thread::sleep(Duration::from_millis(5));
        }
        (events, d.port_name().to_owned(), port)
    });
    let mut c = Client::connect(&file, "test-client 1").unwrap();
    assert_eq!(c.server, "Test Studio");
    let s = state(
        c.call(&Request::Connect {
            port: sim.port.clone(),
            baud: 115_200,
        })
        .unwrap(),
    );
    assert_ne!(s.link, LinkState::Offline);
    assert!(matches!(c.call(&Request::Ports).unwrap(), Reply::Ports(_)));
    drop(c);
    std::thread::sleep(Duration::from_millis(100));
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let (events, port_used, port) = owner.join().unwrap();
    assert_eq!(port_used, port);
    assert_eq!(
        events.first(),
        Some(&Event::Attached {
            client: "test-client 1".into()
        })
    );
    assert!(events.contains(&Event::Handled(Request::Connect {
        port,
        baud: 115_200
    })));
    assert!(events.contains(&Event::Detached {
        client: "test-client 1".into()
    }));
    // The endpoint went with the thread: its file is gone, and so is it.
    assert!(!file.exists());
    assert!(Client::connect(&file, "late").is_err());
}
