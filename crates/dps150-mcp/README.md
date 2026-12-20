# dps150-mcp

The [Model Context Protocol](https://modelcontextprotocol.io) server of
[DPS150 Studio](../../README.md) for the **FNIRSI DPS-150** bench power
supply. It is not a program of its own: `dps150-studio mcp` runs it, so it is
installed and updated with the app. It speaks MCP over stdio and lets an AI
agent read, set, switch, measure and log the power supply, and run sweeps and
sequences.

While DPS150 Studio is open, the server works through its window, so you see
every change the agent makes. While it is closed, the server opens the serial
port itself.

## Setup

```sh
dps150-studio mcp setup
```

adds the server, named `dps150` and run with the full path of the program,
to each of these clients that is installed for the user:

| Client | How |
| --- | --- |
| Claude Code | `claude mcp add --scope user` (its own command) |
| Claude Desktop | `mcpServers` in `claude_desktop_config.json` |
| Cursor | `mcpServers` in `~/.cursor/mcp.json` |

Only the `dps150` entry of a JSON file changes; the file as it was is kept as
`.bak`, and a file that is not valid JSON is left alone. Run it again after
moving the program.

```sh
dps150-studio mcp setup --dry-run                    # say what would change
dps150-studio mcp setup --client cursor              # only this client
dps150-studio mcp setup -- --max-volts 12 --max-amps 1   # with server options
dps150-studio mcp setup --remove                     # take it out again
```

From an AppImage, run the AppImage file with `mcp setup`; the clients then
start that file. A Flatpak cannot reach the clients from its sandbox, so
there `mcp setup` prints the command to add by hand:
`flatpak run io.github.firepinn.DPS150Studio mcp`.

Any other MCP client takes it as a stdio server: the command
`dps150-studio` with the arguments `mcp` and any options. **Settings › AI
agents** in the window shows that command with the full path, ready to copy.

On Linux the user needs access to the serial port (see the main README). On
Windows, `dps150-studio.exe` is a windowed program; typed in a terminal,
`mcp --help` and `mcp setup` borrow the terminal's console to print, and the
prompt may come back before their text does (`| more` waits for it).

## Tools

| Tool | What it does |
| --- | --- |
| `get_status` | Everything the device reports: setpoints, measured output, CV/CC mode, output state, protection trip, limits, memories, input voltage, temperature, charge and energy, versions. |
| `measure` | Waits for fresh readings and gives their mean, minimum and maximum. |
| `log_readings` | Samples the output at an interval for up to 10 minutes. |
| `list_ports` | The serial ports present, and the one in use. |
| `connect` / `disconnect` | Chooses the port, or lets go of it. Other tools connect by themselves when one DPS-150 is attached. |
| `set_setpoints` | Voltage and/or current limit. |
| `set_output` | Switches the output on or off. |
| `set_protection_limit` | OVP, OCP, OPP, OTP or input under-voltage (LVP). |
| `recall_memory` / `store_memory` | Memories M1–M6. |
| `set_metering` | Charge (Ah) and energy (Wh) counting. |
| `set_brightness` | Screen brightness, 1–14. |
| `sweep` | Steps voltage or current from start to stop and measures each step (I-V curves, LEDs, regulators). |
| `run_sequence` | A list of voltage/current/time steps, one or more passes, measured at the end of each step. |

Every tool returns structured content with an output schema. The tools that
only read are marked `readOnlyHint`. The ones that change what reaches the
load are marked `destructiveHint`, so clients can ask before running them.

`sweep` and `run_sequence` switch the output on, and off again when they end
(also after an error or a cancellation) unless `off_when_done` is false. A
protection trip ends them early, with the points measured so far. They send
progress notifications when the client asks for them. One call runs for at
most an hour and 1000 steps.

## Options

| Option | |
| --- | --- |
| `--port PORT` | Port to use when a tool names none (default: the only one present). |
| `--baud RATE` | Serial speed, default 115200. |
| `--max-volts V`, `--max-amps A` | Refuse setpoints above these, whatever the device allows. |
| `--read-only` | Offer only `get_status`, `measure`, `log_readings` and `list_ports`. |
| `--direct` | Never go through DPS150 Studio. |
| `--studio` | Only go through DPS150 Studio; never open the port. |
| `--control-file PATH` | Where DPS150 Studio announces itself (also `$DPS150_CONTROL_FILE`). |

## How it reaches the device

Only one program can open the serial port. DPS150 Studio, unless
**Settings › AI agents** is off, listens on a loopback TCP port and writes
the port and a random token to `control.json`, which only its user can read:
in `$XDG_RUNTIME_DIR/dps150-studio/` on Linux,
`%LOCALAPPDATA%\dps150-studio\` on Windows and
`~/Library/Caches/dps150-studio/` on macOS. The server reads that file,
presents the token, and sends one JSON request per line. The window carries
the requests out on the device it has open, with the same checks it would
apply itself (see `dps150-device`'s `control` module).

The choice is made on each call. If the window is not running, or does not
answer, the server opens the port itself and keeps it until `disconnect`.

The window and the server are the same program, so they update together.
Two different installs that speak different control protocols say so instead
of connecting.
