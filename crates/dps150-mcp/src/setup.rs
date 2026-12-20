// SPDX-License-Identifier: GPL-3.0-only
//! `dps150-studio mcp setup`: adds the server to the AI clients installed for
//! this user, with the path of this very program, or removes it again.
//!
//! Claude Code is told through its own command line (`claude mcp add`), so
//! its configuration stays its business. Claude Desktop and Cursor read a
//! JSON file; only the `dps150` entry of its `mcpServers` changes, and the
//! file as it was is kept next to it as a `.bak`.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Map, Value, json};

/// The name the server goes by in each client.
pub const NAME: &str = "dps150";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientKind {
    ClaudeCode,
    ClaudeDesktop,
    Cursor,
}

impl ClientKind {
    pub const ALL: [ClientKind; 3] = [
        ClientKind::ClaudeCode,
        ClientKind::ClaudeDesktop,
        ClientKind::Cursor,
    ];

    pub fn id(self) -> &'static str {
        match self {
            ClientKind::ClaudeCode => "claude-code",
            ClientKind::ClaudeDesktop => "claude-desktop",
            ClientKind::Cursor => "cursor",
        }
    }

    fn title(self) -> &'static str {
        match self {
            ClientKind::ClaudeCode => "Claude Code",
            ClientKind::ClaudeDesktop => "Claude Desktop",
            ClientKind::Cursor => "Cursor",
        }
    }

    fn from_id(id: &str) -> Option<ClientKind> {
        ClientKind::ALL.into_iter().find(|c| c.id() == id)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    /// The clients to set up; empty for every one found.
    pub clients: Vec<ClientKind>,
    pub remove: bool,
    pub dry_run: bool,
    /// Options for the server, after `mcp`.
    pub server_args: Vec<String>,
}

pub const USAGE: &str = "\
dps150-studio mcp setup: add the MCP server to your AI clients

Usage: dps150-studio mcp setup [options] [-- SERVER OPTIONS]

Adds a server named \"dps150\" that runs this program (with its full path)
as `mcp`, to Claude Code, Claude Desktop and Cursor, each one that is
installed for this user. Run it again after moving the program.

Options:
  --client NAME   Only this client: claude-code, claude-desktop or cursor
                  (repeat for several)
  --remove        Remove the server from the clients instead
  --dry-run       Say what would change, change nothing
  -h, --help      Show this help

Server options after `--` go into the clients' command line, e.g.
  dps150-studio mcp setup -- --max-volts 12 --max-amps 1
";

/// Parses the arguments after `setup`; None when help was asked for.
pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Option<Options>, String> {
    let mut o = Options {
        clients: Vec::new(),
        remove: false,
        dry_run: false,
        server_args: Vec::new(),
    };
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--remove" => o.remove = true,
            "--dry-run" => o.dry_run = true,
            "--client" => {
                let id = args.next().ok_or("--client needs a value")?;
                let c = ClientKind::from_id(&id).ok_or_else(|| {
                    format!("--client: {id} is not one of claude-code, claude-desktop, cursor")
                })?;
                if !o.clients.contains(&c) {
                    o.clients.push(c);
                }
            }
            "--" => o.server_args = args.by_ref().collect(),
            other => return Err(format!("unknown option {other}; see --help")),
        }
    }
    if o.remove && !o.server_args.is_empty() {
        return Err("server options make no sense with --remove".into());
    }
    Ok(Some(o))
}

/// What happened to one client.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// Done (or, with --dry-run, would be done): what.
    Done(String),
    /// Nothing to do: why.
    Skipped(String),
    Failed(String),
}

/// How a client starts this program: the command, and the arguments that
/// come before `mcp`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launcher {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Inside a Flatpak: the clients and their files are out of reach, so
    /// setup can only say what to run.
    pub sandboxed: bool,
}

impl Launcher {
    /// The program at `path`, started directly.
    pub fn at(path: impl Into<PathBuf>) -> Launcher {
        Launcher {
            program: path.into(),
            args: Vec::new(),
            sandboxed: false,
        }
    }

    /// This program as it was installed: `flatpak run <id>` in a Flatpak,
    /// the AppImage file (not its temporary mount) in an AppImage, else the
    /// executable itself.
    pub fn of_this_program() -> std::io::Result<Launcher> {
        let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty());
        if let Some(id) = var("FLATPAK_ID") {
            return Ok(Launcher {
                program: "flatpak".into(),
                args: vec!["run".into(), id.to_string_lossy().into_owned()],
                sandboxed: true,
            });
        }
        if let Some(image) = var("APPIMAGE").map(PathBuf::from)
            && image.is_file()
        {
            return Ok(Launcher::at(image));
        }
        std::env::current_exe().map(Launcher::at)
    }

    /// The arguments a client passes: these, `mcp`, then `server_args`.
    pub fn mcp_args(&self, server_args: &[String]) -> Vec<String> {
        let mut a = self.args.clone();
        a.push("mcp".into());
        a.extend(server_args.iter().cloned());
        a
    }

    /// The whole command line, quoted where a word has a space, for people
    /// to copy.
    pub fn command_line(&self, server_args: &[String]) -> String {
        std::iter::once(self.program.display().to_string())
            .chain(self.mcp_args(server_args))
            .map(|w| {
                if w.contains(' ') {
                    format!("\"{w}\"")
                } else {
                    w
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Sets up (or removes) the server in the clients `o` names, started by
/// `launcher`. `home` is where the clients keep their files.
pub fn run(o: &Options, launcher: &Launcher, home: &Home) -> Vec<(ClientKind, Outcome)> {
    let exe = launcher.program.as_path();
    let all = o.clients.is_empty();
    let chosen = if all {
        ClientKind::ALL.to_vec()
    } else {
        o.clients.clone()
    };
    let args = launcher.mcp_args(&o.server_args);
    chosen
        .into_iter()
        .map(|c| {
            let outcome = match c {
                ClientKind::ClaudeCode => claude_code(o, exe, &args, home),
                ClientKind::ClaudeDesktop | ClientKind::Cursor => {
                    json_client(c, o, exe, &args, home)
                }
            };
            (c, outcome)
        })
        .collect()
}

/// The places the clients live for this user.
#[derive(Clone, Debug, PartialEq)]
pub struct Home {
    /// The user's home folder.
    pub home: Option<PathBuf>,
    /// Where per-user settings go: `%APPDATA%` on Windows, `~/Library/Application
    /// Support` on macOS, `$XDG_CONFIG_HOME` or `~/.config` elsewhere.
    pub config: Option<PathBuf>,
    /// The folders searched for programs.
    pub path: Vec<PathBuf>,
}

impl Home {
    pub fn of_this_user() -> Home {
        let var = |k: &str| {
            std::env::var_os(k)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let home = if cfg!(windows) {
            var("USERPROFILE")
        } else {
            var("HOME")
        };
        let config = if cfg!(windows) {
            var("APPDATA")
        } else if cfg!(target_os = "macos") {
            home.as_ref().map(|h| h.join("Library/Application Support"))
        } else {
            var("XDG_CONFIG_HOME").or_else(|| home.as_ref().map(|h| h.join(".config")))
        };
        let path = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        Home { home, config, path }
    }

    /// The JSON file a client reads, and the folder whose presence says the
    /// client is installed.
    fn json_file(&self, c: ClientKind) -> Option<(PathBuf, PathBuf)> {
        match c {
            ClientKind::ClaudeDesktop => {
                let dir = self.config.as_ref()?.join("Claude");
                Some((dir.join("claude_desktop_config.json"), dir))
            }
            ClientKind::Cursor => {
                let dir = self.home.as_ref()?.join(".cursor");
                Some((dir.join("mcp.json"), dir))
            }
            ClientKind::ClaudeCode => None,
        }
    }

    /// A program on the PATH; on Windows also as .exe or .cmd.
    fn find(&self, name: &str) -> Option<PathBuf> {
        let names: Vec<String> = if cfg!(windows) {
            [".exe", ".cmd", ".bat"]
                .iter()
                .map(|e| format!("{name}{e}"))
                .collect()
        } else {
            vec![name.to_owned()]
        };
        self.path
            .iter()
            .flat_map(|dir| names.iter().map(move |n| dir.join(n)))
            .find(|p| p.is_file())
    }
}

/// The command lines `claude` gets: first the removal of an older entry,
/// then (unless removing) the new one.
pub fn claude_code_commands(o: &Options, exe: &Path, args: &[String]) -> Vec<Vec<String>> {
    let mut lines = vec![
        ["mcp", "remove", "--scope", "user", NAME]
            .map(String::from)
            .to_vec(),
    ];
    if !o.remove {
        let mut add: Vec<String> = ["mcp", "add", "--scope", "user", NAME, "--"]
            .map(String::from)
            .to_vec();
        add.push(exe.display().to_string());
        add.extend(args.iter().cloned());
        lines.push(add);
    }
    lines
}

fn claude_code(o: &Options, exe: &Path, args: &[String], home: &Home) -> Outcome {
    let Some(claude) = home.find("claude") else {
        return Outcome::Skipped("not installed (no `claude` command on the PATH)".into());
    };
    let lines = claude_code_commands(o, exe, args);
    let what = if o.remove {
        "removed from your user settings".to_owned()
    } else {
        "added to your user settings; new Claude Code sessions have it".to_owned()
    };
    if o.dry_run {
        let shown: Vec<String> = lines
            .iter()
            .map(|l| format!("claude {}", l.join(" ")))
            .collect();
        return Outcome::Done(format!("would run: {}", shown.join("; ")));
    }
    for (i, line) in lines.iter().enumerate() {
        let out = match Command::new(&claude).args(line).output() {
            Ok(out) => out,
            Err(e) => return Outcome::Failed(format!("cannot run {}: {e}", claude.display())),
        };
        let removing_old = i == 0;
        // An entry that was not there cannot be removed; that is fine,
        // unless removing was the point.
        if !out.status.success() && (!removing_old || o.remove) {
            let said = String::from_utf8_lossy(&out.stderr);
            let said = said.trim();
            if removing_old && o.remove {
                return Outcome::Skipped(format!("not set up ({said})"));
            }
            return Outcome::Failed(format!("`claude {}` failed: {said}", line.join(" ")));
        }
    }
    Outcome::Done(what)
}

fn json_client(c: ClientKind, o: &Options, exe: &Path, args: &[String], home: &Home) -> Outcome {
    let Some((file, dir)) = home.json_file(c) else {
        return Outcome::Skipped("no home folder to look in".into());
    };
    if !dir.is_dir() {
        return Outcome::Skipped(format!("not installed (no {})", dir.display()));
    }
    let entry = (!o.remove).then(|| server_entry(c, exe, args));
    match edit_config(&file, entry, o.dry_run) {
        Ok(Some(change)) => {
            let after = if o.dry_run || o.remove {
                String::new()
            } else {
                format!("; restart {} to load it", c.title())
            };
            Outcome::Done(format!("{change} {}{after}", file.display()))
        }
        Ok(None) => Outcome::Skipped(if o.remove {
            format!("not set up in {}", file.display())
        } else {
            format!("already set up in {}", file.display())
        }),
        Err(e) => Outcome::Failed(e),
    }
}

/// The entry a JSON client gets for the server.
pub fn server_entry(c: ClientKind, exe: &Path, args: &[String]) -> Value {
    let mut e = Map::new();
    if c == ClientKind::Cursor {
        e.insert("type".into(), json!("stdio"));
    }
    e.insert("command".into(), json!(exe.display().to_string()));
    e.insert("args".into(), json!(args));
    Value::Object(e)
}

/// Puts `entry` under `mcpServers.dps150` in `file`, or removes it for None,
/// keeping everything else as it was. Says what it changed (or would, with
/// `dry_run`); None when the file already says so.
pub fn edit_config(
    file: &Path,
    entry: Option<Value>,
    dry_run: bool,
) -> Result<Option<String>, String> {
    let shown = file.display();
    let text = match std::fs::read_to_string(file) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("cannot read {shown}: {e}")),
    };
    let mut config = match text.as_deref().map(str::trim) {
        None | Some("") => Value::Object(Map::new()),
        Some(t) => serde_json::from_str::<Value>(t)
            .map_err(|e| format!("{shown} is not valid JSON ({e}); not changed"))?,
    };
    let Some(root) = config.as_object_mut() else {
        return Err(format!("{shown} does not hold a JSON object; not changed"));
    };
    let servers = root.entry("mcpServers").or_insert_with(|| json!({}));
    let Some(servers) = servers.as_object_mut() else {
        return Err(format!(
            "mcpServers in {shown} is not an object; not changed"
        ));
    };
    let change = match (entry, servers.get(NAME)) {
        (Some(new), Some(old)) if *old == new => return Ok(None),
        (Some(new), old) => {
            let verb = if old.is_some() {
                "updated in"
            } else {
                "added to"
            };
            servers.insert(NAME.into(), new);
            verb
        }
        (None, None) => return Ok(None),
        (None, Some(_)) => {
            servers.remove(NAME);
            "removed from"
        }
    };
    if dry_run {
        return Ok(Some(format!("would be {change}")));
    }
    let change = change.to_owned();
    let mut out = serde_json::to_string_pretty(&config).map_err(|e| e.to_string())?;
    out.push('\n');
    if let Some(old) = &text {
        let bak = PathBuf::from(format!("{}.bak", file.display()));
        std::fs::write(&bak, old).map_err(|e| format!("cannot write {}: {e}", bak.display()))?;
    }
    let tmp = PathBuf::from(format!("{}.tmp{}", file.display(), std::process::id()));
    std::fs::write(&tmp, out)
        .and_then(|()| std::fs::rename(&tmp, file))
        .map_err(|e| format!("cannot write {shown}: {e}"))?;
    Ok(Some(change))
}

/// Prints the outcomes; true when none failed.
pub fn report(o: &Options, launcher: &Launcher, outcomes: &[(ClientKind, Outcome)]) -> bool {
    let mut ok = true;
    let mut any = false;
    for (c, outcome) in outcomes {
        let (mark, text) = match outcome {
            Outcome::Done(t) => {
                any = true;
                ("+", t)
            }
            Outcome::Skipped(t) => ("-", t),
            Outcome::Failed(t) => {
                ok = false;
                ("!", t)
            }
        };
        println!("{mark} {}: {text}", c.title());
    }
    if !any && ok && !o.remove && o.clients.is_empty() {
        println!(
            "No AI client found. Add the server by hand as the command: {}",
            launcher.command_line(&o.server_args)
        );
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh folder of its own.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dps150-setup-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn opts(args: &[&str]) -> Options {
        parse(args.iter().map(|a| a.to_string())).unwrap().unwrap()
    }

    #[test]
    fn options_are_read() {
        let o = opts(&["--client", "cursor", "--dry-run", "--", "--max-volts", "12"]);
        assert_eq!(o.clients, [ClientKind::Cursor]);
        assert!(o.dry_run && !o.remove);
        assert_eq!(o.server_args, ["--max-volts", "12"]);
        assert!(parse(["--client".into(), "vim".into()]).is_err());
        assert!(parse(["--remove".into(), "--".into(), "--read-only".into()]).is_err());
        assert_eq!(parse(["--help".into()]).unwrap(), None);
    }

    #[test]
    fn a_config_file_changes_only_in_our_entry() {
        let dir = scratch("edit");
        let file = dir.join("config.json");
        let before = "{\n  \"zeta\": 1,\n  \"mcpServers\": {\n    \"other\": {\"command\": \"x\"}\n  },\n  \"alpha\": true\n}\n";
        std::fs::write(&file, before).unwrap();
        let entry = server_entry(
            ClientKind::ClaudeDesktop,
            Path::new("/opt/d s/dps150-studio"),
            &["mcp".into()],
        );

        assert_eq!(
            edit_config(&file, Some(entry.clone()), true)
                .unwrap()
                .as_deref(),
            Some("would be added to")
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            before,
            "a dry run writes nothing"
        );

        assert_eq!(
            edit_config(&file, Some(entry.clone()), false)
                .unwrap()
                .as_deref(),
            Some("added to")
        );
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        let keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, ["zeta", "mcpServers", "alpha"], "order kept");
        assert_eq!(v["mcpServers"]["other"]["command"], "x");
        assert_eq!(
            v["mcpServers"]["dps150"]["command"],
            "/opt/d s/dps150-studio"
        );
        assert_eq!(v["mcpServers"]["dps150"]["args"], json!(["mcp"]));
        assert_eq!(
            std::fs::read_to_string(dir.join("config.json.bak")).unwrap(),
            before
        );

        assert_eq!(
            edit_config(&file, Some(entry), false).unwrap(),
            None,
            "already there"
        );
        let changed = server_entry(
            ClientKind::ClaudeDesktop,
            Path::new("/new"),
            &["mcp".into()],
        );
        assert_eq!(
            edit_config(&file, Some(changed), false).unwrap().as_deref(),
            Some("updated in")
        );
        assert_eq!(
            edit_config(&file, None, false).unwrap().as_deref(),
            Some("removed from")
        );
        assert_eq!(edit_config(&file, None, false).unwrap(), None);
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert!(v["mcpServers"].get("dps150").is_none());
        assert_eq!(v["mcpServers"]["other"]["command"], "x");

        // A file that is not JSON stays as it is.
        std::fs::write(&file, "{ not json").unwrap();
        let e = edit_config(&file, Some(json!({})), false).unwrap_err();
        assert!(e.contains("not valid JSON"), "{e}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ not json");
        // No file yet: one is made.
        let fresh = dir.join("fresh.json");
        edit_config(&fresh, Some(json!({"command": "c"})), false).unwrap();
        assert!(
            std::fs::read_to_string(&fresh)
                .unwrap()
                .contains("\"dps150\"")
        );
    }

    #[test]
    fn only_installed_clients_are_set_up() {
        let dir = scratch("clients");
        let home = Home {
            home: Some(dir.join("home")),
            config: Some(dir.join("config")),
            path: Vec::new(),
        };
        std::fs::create_dir_all(dir.join("config/Claude")).unwrap();
        let exe = &Launcher::at("/usr/bin/dps150-studio");
        let out = run(&opts(&["--", "--read-only"]), exe, &home);
        assert!(
            matches!(&out[0], (ClientKind::ClaudeCode, Outcome::Skipped(_))),
            "{out:?}"
        );
        assert!(
            matches!(&out[1], (ClientKind::ClaudeDesktop, Outcome::Done(_))),
            "{out:?}"
        );
        assert!(
            matches!(&out[2], (ClientKind::Cursor, Outcome::Skipped(_))),
            "{out:?}"
        );
        let v: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.join("config/Claude/claude_desktop_config.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            v["mcpServers"]["dps150"],
            json!({"command": "/usr/bin/dps150-studio", "args": ["mcp", "--read-only"]})
        );

        std::fs::create_dir_all(dir.join("home/.cursor")).unwrap();
        let out = run(&opts(&["--client", "cursor"]), exe, &home);
        assert!(
            matches!(&out[..], [(ClientKind::Cursor, Outcome::Done(_))]),
            "{out:?}"
        );
        let v: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.join("home/.cursor/mcp.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(v["mcpServers"]["dps150"]["type"], "stdio");
    }

    #[test]
    fn a_flatpak_is_started_through_flatpak() {
        let l = Launcher {
            program: "flatpak".into(),
            args: vec!["run".into(), "io.github.firepinn.DPS150Studio".into()],
            sandboxed: true,
        };
        assert_eq!(
            l.command_line(&["--max-volts".into(), "12".into()]),
            "flatpak run io.github.firepinn.DPS150Studio mcp --max-volts 12"
        );
        let entry = server_entry(ClientKind::ClaudeDesktop, &l.program, &l.mcp_args(&[]));
        assert_eq!(
            entry,
            json!({"command": "flatpak", "args": ["run", "io.github.firepinn.DPS150Studio", "mcp"]})
        );
        assert_eq!(
            Launcher::at("/opt/My Apps/dps150-studio").command_line(&[]),
            "\"/opt/My Apps/dps150-studio\" mcp"
        );
    }

    #[test]
    fn claude_code_gets_a_fresh_user_entry() {
        let exe = Path::new("C:\\Program Files\\DPS150 Studio\\dps150-studio.exe");
        let args = ["mcp".to_owned(), "--max-volts".to_owned(), "5".to_owned()];
        let lines = claude_code_commands(&opts(&[]), exe, &args);
        assert_eq!(lines[0], ["mcp", "remove", "--scope", "user", "dps150"]);
        assert_eq!(
            lines[1],
            [
                "mcp",
                "add",
                "--scope",
                "user",
                "dps150",
                "--",
                "C:\\Program Files\\DPS150 Studio\\dps150-studio.exe",
                "mcp",
                "--max-volts",
                "5"
            ]
        );
        assert_eq!(
            claude_code_commands(&opts(&["--remove"]), exe, &args).len(),
            1
        );
    }

    /// A stand-in `claude` that logs its arguments and refuses to remove
    /// what is not there.
    #[cfg(unix)]
    #[test]
    fn claude_code_is_told_through_its_command() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("claude");
        let log = dir.join("log");
        let script = dir.join("claude");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho \"$*\" >> '{}'\n[ \"$2\" = remove ] && [ ! -f '{}/added' ] && {{ echo 'No MCP server found' >&2; exit 1; }}\n[ \"$2\" = add ] && touch '{}/added'\nexit 0\n",
                log.display(),
                dir.display(),
                dir.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let home = Home {
            home: None,
            config: None,
            path: vec![dir.clone()],
        };
        let exe = &Launcher::at("/opt/dps150-studio");
        let out = run(&opts(&["--client", "claude-code"]), exe, &home);
        assert!(matches!(&out[0].1, Outcome::Done(_)), "{out:?}");
        let out = run(&opts(&["--client", "claude-code", "--remove"]), exe, &home);
        assert!(matches!(&out[0].1, Outcome::Done(_)), "{out:?}");
        std::fs::remove_file(dir.join("added")).unwrap();
        let out = run(&opts(&["--client", "claude-code", "--remove"]), exe, &home);
        assert!(
            matches!(&out[0].1, Outcome::Skipped(t) if t.contains("No MCP server found")),
            "{out:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "mcp remove --scope user dps150\n\
             mcp add --scope user dps150 -- /opt/dps150-studio mcp\n\
             mcp remove --scope user dps150\n\
             mcp remove --scope user dps150\n"
        );
    }
}
