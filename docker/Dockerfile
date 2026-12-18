# Build environment: Rust with rustfmt and clippy, the Linux GUI and serial
# libraries, and MinGW for the Windows build.
#   docker build -t dps150-build docker/
FROM rust:1-bookworm
RUN apt-get update && apt-get install -y --no-install-recommends \
      mingw-w64 pkg-config libudev-dev libxkbcommon-dev libwayland-dev libx11-dev libgl1-mesa-dev \
      && rm -rf /var/lib/apt/lists/*
RUN rustup component add rustfmt clippy && rustup target add x86_64-pc-windows-gnu
# Third-party license listing (tools/licenses.sh)
RUN cargo install --locked --features cli cargo-about
# Signing release archives for the in-app updater (zipsign)
RUN cargo install --locked zipsign
