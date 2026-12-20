# Changelog

## 0.2.0 (2026-12-20)

- An MCP server for AI agents, `dps150-studio mcp`: status, setpoints,
  output, protection limits, memories, measuring, logging, sweeps and
  sequences. It works through the open window (**Settings › AI agents**) or,
  without it, over the serial port. `dps150-studio mcp setup` adds it to
  Claude Code, Claude Desktop and Cursor, for an install, an AppImage or a
  Flatpak.
- Fixed: a frame from the device whose checksum byte was 0xF0 crashed the
  frame decoder (seen with the output switched on at some settings).
- Fixed: connecting sometimes failed at once when the DPS-150 took no data
  for a moment right after the port opened; writes now wait up to a second.

## 0.1.1 (2026-12-18)

- AppImage next to the tarball; a Flatpak manifest.
- Serial port open errors are reported.

## 0.1.0 (2026-12-18)

First public version.

- Updates from the GitHub releases: a daily check (can be turned off), and
  signed archives installed from **Settings › About**.
