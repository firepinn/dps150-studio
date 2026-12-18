// SPDX-License-Identifier: GPL-3.0-only
//! The device layer against a simulated DPS-150 on a pseudo-terminal pair,
//! and the window run headless.
// The device tests need a pseudo-terminal pair, which only Unix has; the
// window tests run everywhere.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use std::io::Write;
use std::time::{Duration, Instant};

use dps150_protocol::{self as proto, reg};
use serialport::SerialPort;

use crate::app::{App, Settings};
use crate::device::{Device, Link, Notice, SeqState, Step, SweepPlan, Trip};
use crate::update::State;

/// A device frame: `F0 A1 reg len payload sum`.
fn reply(r: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = vec![proto::DEVICE, proto::kind::READ, r, payload.len() as u8];
    f.extend_from_slice(payload);
    f.push(proto::checksum(r, payload));
    f
}

fn floats(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_le_bytes()).collect()
}

/// A status frame: the front panel set to 3.3 V / 0.5 A, output off.
fn status() -> Vec<u8> {
    let mut f = vec![20.1, 3.3, 0.5, 0.0, 0.0, 0.0, 30.0];
    for m in 1..=6 {
        f.extend([m as f32, 0.5]);
    }
    f.extend([31.0, 5.2, 155.0, 80.0, 4.5]);
    let mut p = floats(&f);
    p.extend([10, 0, 1]);
    p.extend(floats(&[0.0, 0.0]));
    p.extend([0, 0, 1, 0]);
    p.extend(floats(&[30.0, 5.1, 31.0, 5.2, 155.0, 80.0, 30.0]));
    assert_eq!(p.len(), proto::STATUS_LEN);
    reply(reg::STATUS, &p)
}

/// Reads what the app sent until `want` bytes arrived or a second passed.
fn read_bytes(dev: &mut dyn SerialPort, want: usize) -> Vec<u8> {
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

/// Everything the app sent within `ms` milliseconds.
fn drain(dev: &mut dyn SerialPort, ms: u64) -> Vec<u8> {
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

fn pump(d: &mut Device, steps: &[Step], done: impl Fn(&Device) -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !done(d) && Instant::now() < end {
        d.tick(steps);
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn concat(frames: &[Vec<u8>]) -> Vec<u8> {
    frames.concat()
}

/// A device on a pty that has sent its status. The third value keeps the
/// pty's slave end open, so bytes sent just before a close stay readable.
#[cfg(unix)]
fn connected() -> (Device, serialport::TTYPort, serialport::TTYPort) {
    let (mut sim, port) = serialport::TTYPort::pair().expect("pty pair");
    sim.set_timeout(Duration::from_millis(50)).unwrap();
    let mut d = Device::new(None);
    d.connect(port.name().as_deref().expect("pty name"), 115_200);
    d.tick(&[]);
    let expect = concat(&[
        proto::open_session(),
        proto::set_baud(115_200).unwrap(),
        proto::read(reg::STATUS),
    ]);
    assert_eq!(read_bytes(&mut sim, expect.len()), expect);
    // The status arrives in pieces, as it does over USB.
    for piece in status().chunks(32) {
        sim.write_all(piece).unwrap();
        sim.flush().unwrap();
        std::thread::sleep(Duration::from_millis(2));
    }
    pump(&mut d, &[], Device::online);
    assert!(d.online());
    let expect = concat(&[
        proto::read(reg::MODEL),
        proto::read(reg::HARDWARE),
        proto::read(reg::FIRMWARE),
    ]);
    assert_eq!(read_bytes(&mut sim, expect.len()), expect);
    (d, sim, port)
}

fn steps(list: &[(f32, f32, f32)]) -> Vec<Step> {
    list.iter()
        .map(|&(v, a, secs)| Step { v, a, secs })
        .collect()
}

#[test]
fn system_language_maps_to_a_supported_one() {
    assert_eq!(crate::language_for("de-BE"), "de");
    assert_eq!(crate::language_for("pt_BR.UTF-8"), "pt");
    assert_eq!(crate::language_for("zh-Hans-CN"), "zh-CN");
    assert_eq!(crate::language_for("zh_TW"), "zh-CN");
    assert_eq!(crate::language_for("nl-BE"), "en");
    assert_eq!(crate::language_for(""), "en");
}

#[test]
fn every_text_is_translated() {
    let yml = include_str!("../locales/app.yml");
    let keys: Vec<&str> = yml
        .lines()
        .filter(|l| !l.starts_with([' ', '#', '_']) && l.ends_with(':'))
        .map(|l| l.trim_end_matches(':'))
        .collect();
    assert!(keys.len() > 100, "{} keys", keys.len());
    for key in keys {
        for (code, _) in crate::LANGUAGES {
            let text = rust_i18n::t!(key, locale = code);
            assert_ne!(text, key, "{key} has no {code} text");
            let lines = yml.lines().skip_while(|l| *l != format!("{key}:")).skip(1);
            let own = lines
                .take_while(|l| l.starts_with(' '))
                .any(|l| l.trim_start().starts_with(&format!("{code}:")));
            assert!(own, "{key} falls back to English in {code}");
        }
    }
}

#[cfg(unix)]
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

#[cfg(unix)]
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

#[cfg(unix)]
#[test]
fn values_that_are_not_numbers_are_refused() {
    let (mut d, mut sim, _slave) = connected();
    for v in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        d.set_voltage(v);
        d.set_current(v);
        d.set_limit(crate::device::Limit::Ovp, v);
        d.store_preset(1, v, 1.0);
    }
    assert_eq!((d.r.set_v, d.r.set_a), (3.3, 0.5));
    assert!(drain(&mut sim, 150).is_empty());
    for text in ["nan", "inf", "-infinity", "NaN", ""] {
        assert_eq!(crate::widgets::parse_number(text), None, "{text}");
    }
    assert_eq!(crate::widgets::parse_number(" 12,5 "), Some(12.5));
}

#[cfg(unix)]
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

#[cfg(unix)]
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

#[cfg(unix)]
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

fn run(ctx: &egui::Context, app: &mut App, events: Vec<egui::Event>) {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1240.0, 800.0),
        )),
        events,
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| app.frame(ui));
    out.textures_delta.clear();
}

#[test]
fn window_draws_in_every_language() {
    let ctx = egui::Context::default();
    crate::theme::install(&ctx);
    for (code, _) in crate::LANGUAGES {
        let mut app = App::with(
            None,
            Settings {
                language: Some(code.into()),
                ..Default::default()
            },
        );
        for tab in [
            crate::app::Tab::Trace,
            crate::app::Tab::Sweep,
            crate::app::Tab::Sequence,
        ] {
            app.s.tab = tab;
            app.settings_open = true;
            app.licenses_open = tab == crate::app::Tab::Sweep;
            app.confirm_update = tab == crate::app::Tab::Sequence;
            run(&ctx, &mut app, Vec::new());
            run(&ctx, &mut app, Vec::new());
        }
        // Each step of an update, in the About section and the status bar.
        app.licenses_open = false;
        app.confirm_update = false;
        let version = "9.9.9".to_owned();
        for state in [
            State::Checking,
            State::UpToDate,
            State::Available {
                version: version.clone(),
            },
            State::Installing {
                version: version.clone(),
            },
            State::Installed {
                version: version.clone(),
            },
            State::Unreachable("no network".into()),
            State::Failed("no signature".into()),
        ] {
            app.updater.state = state;
            // As the status bar's update badge opens it: at About.
            app.show_about = true;
            run(&ctx, &mut app, Vec::new());
        }
    }
    rust_i18n::set_locale("en");
}

#[test]
fn the_updater_finds_the_program_in_the_released_archives() {
    // The release workflow names each archive's folder after the version
    // without its "v" and the platform, which is where the updater looks.
    let workflow = include_str!("../../../.github/workflows/release.yml");
    for platform in ["linux-x86_64", "windows-x86_64"] {
        let folder = format!("d=dps150-studio-${{GITHUB_REF_NAME#v}}-{platform}");
        assert!(workflow.contains(&folder), "{folder}");
    }
    assert!(workflow.contains("zipsign sign tar"));
    assert!(workflow.contains("zipsign sign zip"));
    assert_eq!(
        crate::update::ARCHIVE_FOLDER,
        "dps150-studio-{{ version }}-{{ target }}/{{ bin }}"
    );
}

#[test]
fn the_back_button_leaves_the_licenses_for_the_settings() {
    let ctx = egui::Context::default();
    crate::theme::install(&ctx);
    let mut app = App::with(
        None,
        Settings {
            language: Some("en".into()),
            ..Default::default()
        },
    );
    app.settings_open = true;
    app.licenses_open = true;
    run(&ctx, &mut app, Vec::new());
    run(
        &ctx,
        &mut app,
        vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(!app.licenses_open);
    assert!(app.settings_open);
    rust_i18n::set_locale("en");
}

#[cfg(unix)]
#[test]
fn typing_a_setpoint_sends_it() {
    let ctx = egui::Context::default();
    crate::theme::install(&ctx);
    let mut app = App::with(
        None,
        Settings {
            language: Some("en".into()),
            ..Default::default()
        },
    );
    let (d, mut sim, _slave) = connected();
    app.dev = d;
    run(&ctx, &mut app, Vec::new());
    ctx.memory_mut(|m| m.request_focus(egui::Id::unique("set-v")));
    run(&ctx, &mut app, Vec::new());
    let key = |k, pressed| egui::Event::Key {
        key: k,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    let select_all = egui::Event::Key {
        key: egui::Key::A,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND,
    };
    run(
        &ctx,
        &mut app,
        vec![select_all.clone(), egui::Event::Text("13.5".into())],
    );
    run(
        &ctx,
        &mut app,
        vec![key(egui::Key::Enter, true), key(egui::Key::Enter, false)],
    );
    run(&ctx, &mut app, Vec::new());
    assert_eq!(app.dev.r.set_v, 13.5);
    let expect = proto::set_voltage(13.5);
    let got = read_bytes(&mut sim, 64);
    assert!(
        got.windows(expect.len()).any(|w| w == expect.as_slice()),
        "{got:02X?}"
    );

    // Something that is not a number changes nothing.
    ctx.memory_mut(|m| m.request_focus(egui::Id::unique("set-v")));
    run(&ctx, &mut app, Vec::new());
    run(
        &ctx,
        &mut app,
        vec![select_all, egui::Event::Text("inf".into())],
    );
    run(
        &ctx,
        &mut app,
        vec![key(egui::Key::Enter, true), key(egui::Key::Enter, false)],
    );
    run(&ctx, &mut app, Vec::new());
    assert_eq!(app.dev.r.set_v, 13.5);
    let sent = drain(&mut sim, 150);
    assert!(
        !sent
            .windows(2)
            .any(|w| w == [proto::HOST, proto::kind::WRITE]),
        "no writes: {sent:02X?}"
    );
}

/// A stand-in for the GitHub API with one release, v9.9.9, whose Linux
/// archive is `archive`. Answers until the test ends.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn release_server(archive: Vec<u8>) -> String {
    use std::io::Read;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let name = "dps150-studio-9.9.9-linux-x86_64.tar.gz";
    let release = format!(
        r#"{{"tag_name":"v9.9.9","created_at":"2026-12-01T00:00:00Z","name":"v9.9.9","assets":[{{"name":"{name}","url":"{base}/download/{name}"}}]}}"#
    );
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => request.extend_from_slice(&buf[..n]),
                }
            }
            let head = String::from_utf8_lossy(&request);
            let path = head.split_whitespace().nth(1).unwrap_or("");
            let body: Vec<u8> = if path.ends_with("/releases/latest") {
                release.clone().into_bytes()
            } else if path.contains("/releases") {
                format!("[{release}]").into_bytes()
            } else if path.starts_with("/download/") {
                archive.clone()
            } else {
                Vec::new()
            };
            let status = if body.is_empty() {
                "404 Not Found"
            } else {
                "200 OK"
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(&body);
        }
    });
    base
}

/// A release archive as the workflow packs it, signed with `key` if given.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn release_archive(program: &[u8], key: Option<&zipsign_api::SigningKey>) -> Vec<u8> {
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    ));
    let mut header = tar::Header::new_gnu();
    header.set_size(program.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    tar.append_data(
        &mut header,
        "dps150-studio-9.9.9-linux-x86_64/dps150-studio",
        program,
    )
    .unwrap();
    let gz = tar.into_inner().unwrap().finish().unwrap();
    let Some(key) = key else { return gz };
    let mut signed = std::io::Cursor::new(Vec::new());
    zipsign_api::sign::copy_and_sign_tar(
        &mut std::io::Cursor::new(gz),
        &mut signed,
        std::slice::from_ref(key),
        Some(b"dps150-studio-9.9.9-linux-x86_64.tar.gz"),
    )
    .unwrap();
    signed.into_inner()
}

/// Checks for and installs v9.9.9 from `archive` over a program that says
/// "old". Returns the final state and what the program file holds.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn update_from(archive: Vec<u8>, trusted: [u8; 32], dir: &str) -> (State, Vec<u8>) {
    use crate::update::{Source, Updater};
    let dir = std::env::temp_dir().join(format!("dps150-update-{}-{dir}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let program = dir.join("dps150-studio");
    std::fs::write(&program, b"old").unwrap();
    let mut up = Updater::from(Source {
        api: release_server(archive),
        keys: vec![trusted],
        install_into: Some(program.clone()),
    });
    let ctx = egui::Context::default();
    let settle = |up: &mut Updater| {
        let end = Instant::now() + Duration::from_secs(20);
        while up.busy() && Instant::now() < end {
            up.poll();
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    up.check(&ctx);
    settle(&mut up);
    assert_eq!(
        up.state,
        State::Available {
            version: "9.9.9".into()
        }
    );
    up.install(&ctx);
    settle(&mut up);
    let held = std::fs::read(&program).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (up.state, held)
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn an_update_is_installed_only_with_a_trusted_signature() {
    let ours = zipsign_api::SigningKey::from_bytes(&[7; 32]);
    let theirs = zipsign_api::SigningKey::from_bytes(&[9; 32]);
    let trusted = ours.verifying_key().to_bytes();

    let (state, program) = update_from(release_archive(b"new", Some(&ours)), trusted, "signed");
    assert_eq!(
        state,
        State::Installed {
            version: "9.9.9".into()
        }
    );
    assert_eq!(program, b"new");

    let (state, program) = update_from(release_archive(b"new", None), trusted, "unsigned");
    assert!(matches!(state, State::Failed(_)), "{state:?}");
    assert_eq!(program, b"old");

    let (state, program) = update_from(release_archive(b"new", Some(&theirs)), trusted, "foreign");
    assert!(matches!(state, State::Failed(_)), "{state:?}");
    assert_eq!(program, b"old");
}
