#!/bin/sh
# Runs a command in the dps150-build image (docker/Dockerfile) with the
# project at /w, e.g.  tools/dev.sh cargo test --workspace
# The cargo registry is cached in a named volume; output goes to target/.
here=$(cd "$(dirname "$0")/.." && pwd)
exec docker run --rm -i \
  -v "$here":/w -w /w \
  -v dps150-cargo-registry:/usr/local/cargo/registry \
  -e CARGO_TARGET_DIR=/w/target \
  dps150-build bash -c "$* ; rc=\$?; chown -R $(id -u):$(id -g) /w 2>/dev/null; exit \$rc"
