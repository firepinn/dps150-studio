// SPDX-License-Identifier: GPL-3.0-only
//! The window run headless, against a simulated DPS-150 where it needs one.
// The device tests need a pseudo-terminal pair, which only Unix has; the
// window tests run everywhere.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use std::io::Write;
use std::time::{Duration, Instant};

use dps150_protocol as proto;

#[cfg(unix)]
use dps150_device::testing::{connected, drain, read_bytes};

use crate::app::{App, Settings};
use crate::update::State;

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
fn typed_values_that_are_not_numbers_are_refused() {
    for text in ["nan", "inf", "-infinity", "NaN", ""] {
        assert_eq!(crate::widgets::parse_number(text), None, "{text}");
    }
    assert_eq!(crate::widgets::parse_number(" 12,5 "), Some(12.5));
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
    // Only the Linux archive is published until the Windows exe is tested.
    let workflow = include_str!("../../../.github/workflows/release.yml");
    let folder = "d=dps150-studio-$v-linux-x86_64";
    assert!(workflow.contains(folder), "{folder}");
    assert!(workflow.contains("zipsign sign tar"));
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
