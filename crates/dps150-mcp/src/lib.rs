// SPDX-License-Identifier: GPL-3.0-only
//! The Model Context Protocol server of DPS150 Studio, for the FNIRSI DPS-150
//! bench power supply, over stdio: `dps150-studio mcp`. It works through the
//! DPS150 Studio window while one runs, and over the serial port directly
//! when none does. Being part of the same program, it is installed and
//! updated with the window.
//! An independent project, not made or endorsed by FNIRSI.

mod bench;
mod server;
pub mod setup;

use std::path::PathBuf;
use std::process::ExitCode;

use rmcp::ServiceExt;

use crate::bench::{Bench, Policy};
use crate::server::{Config, Dps150};

const USAGE: &str = "\
dps150-studio mcp: the MCP server for AI agents (stdio)

Usage: dps150-studio mcp [options]
       dps150-studio mcp setup [--client NAME] [--remove] [--dry-run] [-- OPTIONS]

While the DPS150 Studio window is open (and lets AI agents in, see its
settings), the tools work through it; otherwise this server opens the serial
port.

Options:
  --port PORT          Serial port to use when a tool names none, e.g.
                       /dev/ttyACM0 or COM3 (default: the only one present)
  --baud RATE          Serial speed (default 115200)
  --direct             Never go through DPS150 Studio
  --studio             Only go through DPS150 Studio, never open the port
  --max-volts V        Refuse voltage setpoints above V
  --max-amps A         Refuse current setpoints above A
  --read-only          Offer only the tools that read; nothing is changed
  --control-file PATH  Where DPS150 Studio announces itself (default: its
                       runtime folder, or $DPS150_CONTROL_FILE)
  -h, --help           Show this help
  -V, --version        Show the version

Add it to Claude Code, Claude Desktop and Cursor with:
  dps150-studio mcp setup
(see `dps150-studio mcp setup --help`).
";

fn parse(
    args: impl IntoIterator<Item = String>,
) -> Result<Option<(Config, Policy, Option<PathBuf>)>, String> {
    let mut cfg = Config {
        port: None,
        baud: 115_200,
        max_volts: None,
        max_amps: None,
        read_only: false,
    };
    let mut policy = Policy::Auto;
    let mut control_file = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().ok_or_else(|| format!("{name} needs a value"));
        let number = |name: &str, v: String| -> Result<f32, String> {
            v.parse::<f32>()
                .ok()
                .filter(|n| n.is_finite() && *n >= 0.0)
                .ok_or_else(|| format!("{name}: {v} is not a number of zero or more"))
        };
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("dps150-studio mcp {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--port" => cfg.port = Some(value("--port")?),
            "--baud" => {
                let v = value("--baud")?;
                cfg.baud = v
                    .parse()
                    .ok()
                    .filter(|b| dps150_protocol::BAUD_RATES.contains(b))
                    .ok_or_else(|| {
                        format!("--baud: use one of {:?}", dps150_protocol::BAUD_RATES)
                    })?;
            }
            "--direct" => policy = Policy::Direct,
            "--studio" => policy = Policy::Studio,
            "--max-volts" => cfg.max_volts = Some(number("--max-volts", value("--max-volts")?)?),
            "--max-amps" => cfg.max_amps = Some(number("--max-amps", value("--max-amps")?)?),
            "--read-only" => cfg.read_only = true,
            "--control-file" => control_file = Some(PathBuf::from(value("--control-file")?)),
            other => return Err(format!("unknown option {other}; see --help")),
        }
    }
    Ok(Some((cfg, policy, control_file)))
}

/// Serves MCP on stdin and stdout until the client leaves. `args` are the
/// options after `mcp`.
pub fn run(args: impl IntoIterator<Item = String>) -> ExitCode {
    let mut args = args.into_iter().peekable();
    if args.peek().map(String::as_str) == Some("setup") {
        args.next();
        return setup_command(args);
    }
    let (cfg, policy, control_file) = match parse(args) {
        Ok(Some(parsed)) => parsed,
        Ok(None) => return ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("dps150-studio mcp: {e}");
            return ExitCode::from(2);
        }
    };
    let discovery = control_file.or_else(dps150_device::endpoint::default_discovery_path);
    let server = Dps150::new(Bench::new(policy, discovery), cfg);
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("dps150-studio mcp: {e}");
            return ExitCode::FAILURE;
        }
    };
    let result = runtime.block_on(async {
        let service = server
            .serve(rmcp::transport::stdio())
            .await
            .map_err(|e| e.to_string())?;
        service.waiting().await.map_err(|e| e.to_string())?;
        Ok::<(), String>(())
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("dps150-studio mcp: {e}");
            ExitCode::FAILURE
        }
    }
}

fn setup_command(args: impl IntoIterator<Item = String>) -> ExitCode {
    let o = match setup::parse(args) {
        Ok(Some(o)) => o,
        Ok(None) => {
            print!("{}", setup::USAGE);
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("dps150-studio mcp setup: {e}");
            return ExitCode::from(2);
        }
    };
    // The clients would start the server with these; refuse them now
    // rather than there.
    let asks_help = o
        .server_args
        .iter()
        .any(|a| matches!(a.as_str(), "-h" | "--help" | "-V" | "--version"));
    if asks_help || parse(o.server_args.clone()).is_err() {
        let why = parse(o.server_args.clone())
            .err()
            .unwrap_or_else(|| "--help and --version are not server options".into());
        eprintln!("dps150-studio mcp setup: server options: {why}");
        return ExitCode::from(2);
    }
    let launcher = match setup::Launcher::of_this_program() {
        Ok(l) => l,
        Err(e) => {
            eprintln!("dps150-studio mcp setup: cannot tell where this program is: {e}");
            return ExitCode::FAILURE;
        }
    };
    if launcher.sandboxed {
        // The clients live outside the sandbox; say what to run there.
        let command = launcher.command_line(&o.server_args);
        println!(
            "Inside the Flatpak this cannot reach your AI clients. Add the server\n\
             from a terminal instead, for Claude Code with:\n\n  \
             claude mcp add --scope user dps150 -- {command}\n\n\
             or in any other client as the command: {command}"
        );
        return ExitCode::SUCCESS;
    }
    let outcomes = setup::run(&o, &launcher, &setup::Home::of_this_user());
    if setup::report(&o, &launcher, &outcomes) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests;
