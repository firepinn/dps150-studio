# DPS150 Studio

Open-source control software for the **FNIRSI DPS-150** (DPS150) bench power
supply, for **Linux** over USB serial. Set voltage and current,
switch the output, watch live readings and a trace, record to Excel, run
voltage/current sweeps and step sequences, and manage the memories and
protection limits, from one window.

![DPS150 Studio connected to a DPS-150](docs/screenshot.png)

![Output on, with a live trace of voltage and current](docs/screenshot-output.png)

DPS150 Studio is an independent open-source project. It is not made, endorsed
or supported by FNIRSI.

## Features

- Live readout of output voltage, current and power, constant-voltage or
  constant-current mode, input voltage and temperature.
- Voltage and current setpoints: type them, or step them with the mouse wheel
  while the field has focus (Shift for fine steps).
- Output on/off, also with F12.
- The six memories (M1–M6): recall and store.
- A live trace of voltage and current, with recording and export to `.xlsx`.
- Voltage and current sweeps: from, to, step and time per step.
- Step sequences: a table of voltage, current and time steps, run once or
  in loops, automatically or one step at a time.
- Protection limits (OVP, OCP, OPP, OTP, input under-voltage), screen
  brightness, charge and energy metering.
- Restart into the firmware update mode (the device then shows up as a USB
  drive for FNIRSI's firmware file).
- English, 中文, Deutsch, Русский, Português, 日本語 and 한국어; it follows
  the system language and can be changed in the settings.
- Updates itself from the GitHub releases, after you press **Install update**.

## Status

Early, but it works on a real DPS-150P. Reports from other devices are
welcome: please open an issue with your firmware and hardware versions (shown
in the window once connected).

## Install

Download a release from the
[releases page](https://github.com/firepinn/dps150-studio/releases).

Only the Linux release is published for now. The Windows build
infrastructure is in the repository — the pinned container image in
`docker/` cross-compiles `dps150-studio.exe` with `cargo zigbuild` — but it
is not deployed to a release yet, and the executable has not been tested on
Windows.

**Linux.** Unpack the archive and run `./install.sh`. It puts `dps150-studio`
in `~/.local/bin` and adds the menu entry and icons (`./install.sh
--uninstall` removes them). The DPS-150 appears as `/dev/ttyACM0` or similar.
To open it without root, your user must be in the group that owns serial
ports, usually `dialout` (`uucp` on Arch):

```sh
sudo usermod -aG dialout "$USER"   # then log out and in again
```

**AppImage.** No install: make `dps150-studio-<version>-x86_64.AppImage`
executable and run it. It needs FUSE, or run it with `--appimage-extract`
and execute the extracted `AppRun`.

**Flatpak.** The release carries a `dps150-studio-<version>-x86_64.flatpak`
bundle:

```sh
flatpak --user install ./dps150-studio-<version>-x86_64.flatpak
flatpak run io.github.firepinn.DPS150Studio
```

A pull request to put it on Flathub is open; until it merges, install the
bundle from the release as above.

**macOS.** Not tested. It may build from source.

### Updates

Once a day the app asks GitHub whether there is a newer release; nothing else
is sent. A newer version shows up in the status bar and under **Settings ›
About**. **Install update** downloads the archive for your system, checks its
signature against the key built into the app (`crates/dps150-studio/assets/update-key.pub`) and
replaces the program; the new version runs after a restart. An archive without
a valid signature is not installed. Turn the daily check off in the same
place.

## Using it

Connect the DPS-150 with USB, pick its port in the bar at the top and press
**Connect**. The app reads the device's full state first; until then the
setpoints show dashes and nothing can be switched.

Things to know when you have a load connected:

- **F12 switches the output** whenever no text field has focus.
- **Sweeps and sequences switch the output on** by themselves, after sending
  their first setpoints. A protection trip stops them.
- **Disconnecting or closing the app leaves the output as it is.** Switch it
  off first if that matters.
- **Restart into update mode** asks for confirmation; the device then stops
  normal operation until it is updated or switched off and on.

## Build from source

You need Rust (see `rust-version` in `Cargo.toml`). On Linux, also:

```sh
# Debian/Ubuntu
sudo apt install pkg-config libudev-dev libxkbcommon-dev libwayland-dev libx11-dev libgl1-mesa-dev
# Fedora
sudo dnf install pkgconf-pkg-config systemd-devel libxkbcommon-devel wayland-devel libX11-devel mesa-libGL-devel
```

Then:

```sh
cargo build --release            # target/release/dps150-studio
cargo test --workspace
```

A containerized build environment with all of this is in `docker/`, run
through `./dev`:

```sh
docker build -t dps150-build docker/
tools/dev.sh cargo build --release
```

## Project layout

- `crates/dps150-protocol` — the serial protocol: frames, checksums, and a
  decoder that reassembles the device's byte stream into typed reports. No
  I/O, no UI.
- `crates/dps150-studio` — the app (egui/eframe).
- `tools/sim_dps150.py` — a simulated DPS-150 on a pseudo-terminal, for
  trying the app without hardware.
- `packaging/linux` — desktop entry and install script.

## Credits

The protocol knowledge comes from the public work of
[cho45/fnirsi-dps-150](https://github.com/cho45/fnirsi-dps-150) and
[Philipp-IoT/fnirsi_protocol](https://philipp-iot.github.io/fnirsi_protocol/).
Other projects for the DPS-150:
[svenk123/dps150tool](https://github.com/svenk123/dps150tool) (C command
line), [mmgalushka/dps150](https://github.com/mmgalushka/dps150) (terminal UI),
[xdevapp/dps-150](https://github.com/xdevapp/dps-150) (macOS).

## License

DPS150 Studio is free software under the
[GNU General Public License version 3](LICENSE) only. It bundles the IBM Plex
and Noto Sans CJK fonts under the SIL Open Font License 1.1 (see
`crates/dps150-studio/assets/fonts`), and is built from Rust libraries under
their own licenses (listed in the app's About section and in
`crates/dps150-studio/licenses/rust-libraries.txt`).

"FNIRSI" and "DPS-150" are names of FNIRSI's products, used here only to say
which device this software works with.
