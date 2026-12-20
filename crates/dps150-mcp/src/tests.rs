// SPDX-License-Identifier: GPL-3.0-only
//! The tools as an MCP client sees them, against a simulated DPS-150 on a
//! pseudo-terminal (Unix only): directly, and through a stand-in for
//! DPS150 Studio's window.
#![cfg(unix)]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use dps150_device::Device;
use dps150_device::endpoint::Endpoint;
use dps150_device::testing::Sim;
use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::service::RunningService;
use rmcp::{RoleClient, ServiceExt};
use serde_json::{Value, json};

use crate::bench::{Bench, Policy};
use crate::server::{Config, Dps150};

fn config(port: &str) -> Config {
    Config {
        port: Some(port.to_owned()),
        baud: 115_200,
        max_volts: None,
        max_amps: None,
        read_only: false,
    }
}

/// A client talking to `server` over an in-memory pipe.
async fn client(server: Dps150) -> RunningService<RoleClient, ()> {
    let (server_end, client_end) = tokio::io::duplex(1 << 16);
    tokio::spawn(async move {
        if let Ok(running) = server.serve(server_end).await {
            let _ = running.waiting().await;
        }
    });
    ().serve(client_end).await.expect("handshake")
}

async fn call_raw(c: &RunningService<RoleClient, ()>, tool: &str, args: Value) -> CallToolResult {
    let Value::Object(args) = args else {
        panic!("arguments must be an object")
    };
    c.call_tool(CallToolRequestParams::new(tool.to_owned()).with_arguments(args))
        .await
        .expect("call")
}

/// The structured result of a call that worked.
async fn call(c: &RunningService<RoleClient, ()>, tool: &str, args: Value) -> Value {
    let r = call_raw(c, tool, args).await;
    assert_ne!(r.is_error, Some(true), "{tool} failed: {:?}", r.content);
    r.structured_content.expect("structured content")
}

/// The message of a call that was refused.
async fn refusal(c: &RunningService<RoleClient, ()>, tool: &str, args: Value) -> String {
    let r = call_raw(c, tool, args).await;
    assert_eq!(r.is_error, Some(true), "{tool} should fail: {r:?}");
    serde_json::to_string(&r.content).unwrap()
}

/// What the simulated device is set to (one lock: a second would wait on the first).
fn setpoints(sim: &Sim) -> (f32, f32) {
    let s = sim.state();
    (s.set_v, s.set_a)
}

fn close(a: &Value, b: f64) -> bool {
    a.as_f64().is_some_and(|a| (a - b).abs() < 1e-3)
}

#[tokio::test(flavor = "multi_thread")]
async fn tools_drive_the_device_directly() {
    let sim = Sim::start();
    let c = client(Dps150::new(
        Bench::new(Policy::Direct, None),
        config(&sim.port),
    ))
    .await;

    // It connects by itself.
    let s = call(&c, "get_status", json!({})).await;
    assert_eq!(s["via"], "direct");
    assert_eq!(s["link"], "online");
    assert!(close(&s["set_volts"], 3.3), "{s}");

    let s = call(&c, "set_setpoints", json!({"volts": 5.0, "amps": 1.0})).await;
    assert!(
        close(&s["set_volts"], 5.0) && close(&s["set_amps"], 1.0),
        "{s}"
    );
    assert_eq!(setpoints(&sim), (5.0, 1.0));

    let e = refusal(&c, "set_setpoints", json!({"volts": 40.0})).await;
    assert!(e.contains("30 V"), "{e}");
    let e = refusal(&c, "set_setpoints", json!({})).await;
    assert!(e.contains("volts, amps or both"), "{e}");

    // 5 V into 10 Ω: 0.5 A, regulating the voltage.
    let s = call(&c, "set_output", json!({"on": true})).await;
    assert_eq!(s["output_on"], true);
    let m = call(&c, "measure", json!({"samples": 3})).await;
    assert_eq!(m["samples"], 3);
    assert!(
        close(&m["volts"]["mean"], 5.0) && close(&m["amps"]["mean"], 0.5),
        "{m}"
    );
    assert_eq!(m["mode"], "cv");

    // Above 0.5 A the current limit holds: 0.2 A, 2 V.
    call(&c, "set_setpoints", json!({"amps": 0.2})).await;
    let m = call(&c, "measure", json!({"samples": 2})).await;
    assert_eq!(m["mode"], "cc", "{m}");
    assert!(close(&m["volts"]["mean"], 2.0), "{m}");

    let log = call(
        &c,
        "log_readings",
        json!({"seconds": 0.3, "interval_ms": 100}),
    )
    .await;
    assert_eq!(log["samples"].as_array().unwrap().len(), 4, "{log}");
    assert!(log["stopped_because"].is_null());

    let s = call(
        &c,
        "store_memory",
        json!({"slot": 2, "volts": 4.0, "amps": 0.3}),
    )
    .await;
    assert!(close(&s["memories"][1]["volts"], 4.0), "{s}");
    assert_eq!(sim.state().memories[1], (4.0, 0.3));
    call(&c, "recall_memory", json!({"slot": 2})).await;
    assert_eq!(setpoints(&sim), (4.0, 0.3));
    call(&c, "set_output", json!({"on": false})).await;
    assert!(!sim.state().output);

    let ports = call(&c, "list_ports", json!({})).await;
    assert_eq!(ports["connected_port"], sim.port.as_str());
    c.cancel().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sweep_measures_each_step_and_switches_off() {
    let sim = Sim::start();
    let c = client(Dps150::new(
        Bench::new(Policy::Direct, None),
        config(&sim.port),
    ))
    .await;
    let run = call(
        &c,
        "sweep",
        json!({"quantity": "voltage", "start": 1.0, "stop": 3.0, "step": 1.0, "hold": 1.0, "dwell_ms": 100}),
    )
    .await;
    assert_eq!(run["completed"], true, "{run}");
    let points = run["points"].as_array().unwrap();
    assert_eq!(points.len(), 3);
    for (p, v) in points.iter().zip([1.0, 2.0, 3.0]) {
        assert!(close(&p["set_volts"], v) && close(&p["volts"], v), "{p}");
        assert!(close(&p["amps"], v / 10.0), "{p}");
    }
    assert_eq!(run["output_on_at_end"], false);
    assert!(!sim.state().output);

    // An over-current trip at 3 V (0.3 A > 0.25 A) ends it early.
    call(
        &c,
        "set_protection_limit",
        json!({"limit": "ocp", "value": 0.25}),
    )
    .await;
    let run = call(
        &c,
        "sweep",
        json!({"quantity": "voltage", "start": 1.0, "stop": 5.0, "step": 1.0, "hold": 1.0, "dwell_ms": 150}),
    )
    .await;
    assert_eq!(run["completed"], false, "{run}");
    let why = run["stopped_because"].as_str().unwrap();
    assert!(why.contains("OCP"), "{why}");
    assert!(run["points"].as_array().unwrap().len() < 5);
    assert_eq!(run["protection_trip"], "ocp");
    assert_eq!(run["output_on_at_end"], false);

    let seq = call(
        &c,
        "run_sequence",
        json!({"steps": [{"volts": 1.0, "amps": 1.0, "seconds": 0.1}, {"volts": 2.0, "amps": 1.0, "seconds": 0.1}], "loops": 2, "off_when_done": false}),
    )
    .await;
    assert_eq!(seq["completed"], true, "{seq}");
    let passes: Vec<_> = seq["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["pass"].as_u64().unwrap(), p["step"].as_u64().unwrap()))
        .collect();
    assert_eq!(passes, [(1, 1), (1, 2), (2, 1), (2, 2)]);
    assert_eq!(seq["output_on_at_end"], true);
    assert!(sim.state().output);
    c.cancel().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn limits_given_to_the_server_hold() {
    let sim = Sim::start();
    let cfg = Config {
        max_volts: Some(5.0),
        max_amps: Some(1.0),
        ..config(&sim.port)
    };
    let c = client(Dps150::new(Bench::new(Policy::Direct, None), cfg)).await;
    let e = refusal(&c, "set_setpoints", json!({"volts": 6.0})).await;
    assert!(e.contains("--max-volts"), "{e}");
    let e = refusal(
        &c,
        "sweep",
        json!({"quantity": "current", "start": 0.1, "stop": 2.0, "step": 0.1, "hold": 3.0}),
    )
    .await;
    assert!(e.contains("--max-amps"), "{e}");
    assert!(sim.state().writes.is_empty(), "nothing was written");
    c.cancel().await.unwrap();

    let read_only = Config {
        read_only: true,
        ..config(&sim.port)
    };
    let c = client(Dps150::new(Bench::new(Policy::Direct, None), read_only)).await;
    let tools = c.list_all_tools().await.unwrap();
    let names: Vec<_> = tools.iter().map(|t| t.name.to_string()).collect();
    assert_eq!(names.len(), 4, "{names:?}");
    for tool in crate::server::CONTROL_TOOLS {
        assert!(!names.iter().any(|n| n == tool), "{tool} is listed");
    }
    call(&c, "get_status", json!({})).await;
    assert!(sim.state().writes.is_empty(), "nothing was written");
    c.cancel().await.unwrap();
}

/// A discovery file in a fresh folder of its own.
fn scratch_file(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dps150-mcp-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir.join("control.json")
}

#[tokio::test(flavor = "multi_thread")]
async fn tools_go_through_the_window_while_it_runs() {
    let sim = Sim::start();
    let file = scratch_file("studio");

    // A stand-in for DPS150 Studio: a thread that owns a device and serves
    // its endpoint, as the window does every frame.
    let stop = Arc::new(AtomicBool::new(false));
    let (flag, f) = (stop.clone(), file.clone());
    let window = std::thread::spawn(move || {
        let endpoint = Endpoint::start(&f, "DPS150 Studio test", None).unwrap();
        let mut d = Device::new(None);
        while !flag.load(Ordering::SeqCst) {
            d.tick(&[]);
            endpoint.serve(&mut d);
            std::thread::sleep(Duration::from_millis(5));
        }
        d.r.set_v
    });
    let end = std::time::Instant::now() + Duration::from_secs(2);
    while !file.exists() && std::time::Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }

    let c = client(Dps150::new(
        Bench::new(Policy::Auto, Some(file.clone())),
        config(&sim.port),
    ))
    .await;
    let s = call(&c, "connect", json!({})).await;
    assert_eq!(s["via"], "studio");
    assert_eq!(s["link"], "online");
    let s = call(&c, "set_setpoints", json!({"volts": 7.5})).await;
    assert_eq!(s["via"], "studio");
    assert_eq!(sim.state().set_v, 7.5);

    // The window closes: its device lets go of the port, and the server
    // opens the port itself.
    stop.store(true, Ordering::SeqCst);
    assert_eq!(window.join().unwrap(), 7.5, "the window's device was used");
    let s = call(&c, "get_status", json!({})).await;
    assert_eq!(s["via"], "direct");
    assert_eq!(s["link"], "online");
    assert!(close(&s["set_volts"], 7.5), "{s}");
    c.cancel().await.unwrap();

    // Told to use only the window, it says why it cannot.
    let c = client(Dps150::new(
        Bench::new(Policy::Studio, Some(file)),
        config(&sim.port),
    ))
    .await;
    let e = refusal(&c, "get_status", json!({})).await;
    assert!(e.contains("DPS150 Studio cannot be reached"), "{e}");
    c.cancel().await.unwrap();
}
