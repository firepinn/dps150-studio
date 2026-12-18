# Runs the Linux build headless for screenshots: Xvfb, Mesa (llvmpipe), xdotool,
# ImageMagick, and socat + Python for the simulated power supply.
#   docker build -t dps150-run docker/run/
FROM debian:trixie
RUN apt-get update && apt-get install -y --no-install-recommends \
      xvfb xauth x11-utils xdotool imagemagick libxcursor1 libxi6 libxrandr2 libx11-xcb1 \
      libxkbcommon0 libxkbcommon-x11-0 libgl1 libegl1 libgl1-mesa-dri libudev1 \
      socat python3 \
      && rm -rf /var/lib/apt/lists/*
