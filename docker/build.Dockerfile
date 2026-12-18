# The build image: everything `cargo fmt/clippy/test/deny` and the release
# builds run, and nothing they do not. ./dev uses it by default and tags it
# dps150-build:<hash of the contents of this file and rust-toolchain.toml>.
# Packaging the downloads needs more (zig, cargo-zigbuild, zipsign); that is
# docker/package.Dockerfile, which starts from this image.
#
# Pinned versions (bump deliberately, each in its own commit):
#   rust          1.95        (matches rust-toolchain.toml / rust-version)
#   cargo-deny    0.20.2
#   cargo-about   0.9.3       (built from source: the one way that gives the
#                             same binary every time)
FROM rust:1.95-slim-bookworm

ENV DEBIAN_FRONTEND=noninteractive \
    CARGO_TERM_COLOR=always \
    HOME=/home/dev

# System packages:
# - gcc and g++: the linker driver
# - mesa, Xvfb, X11/Wayland/xkb libs: headless egui/eframe tests
# - udev/alsa/pulse: the serial and audio dependencies of the app
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates curl pkg-config xz-utils git \
      gcc g++ \
      xvfb \
      libgl1 libglx-mesa0 libegl1 libegl-mesa0 libgl1-mesa-dri libgles2 \
      libvulkan1 \
      libx11-dev libxcursor-dev libxinerama-dev libxi-dev libxrandr-dev \
      libxkbcommon-dev libxkbcommon-x11-0 libglib2.0-0 \
      libwayland-dev libwayland-client0 libwayland-cursor0 libwayland-egl1 \
      libasound2-dev libpulse-dev libudev-dev \
 && rm -rf /var/lib/apt/lists/*

RUN rustup component add rustfmt clippy \
 && rustup target add x86_64-pc-windows-gnu \
 && cargo install --locked --version 0.20.2 cargo-deny \
 && cargo install --locked --version 0.9.3 --features cli cargo-about