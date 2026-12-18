#!/bin/sh
# Regenerates the license texts of the Rust libraries the app is built from
# (shown in its About section). Run after changing dependencies; CI checks
# that the file is current.
set -e
here=$(cd "$(dirname "$0")/.." && pwd)
"$here/tools/dev.sh" 'cargo about generate --workspace --locked --fail -c about.toml tools/licenses.hbs -o crates/dps150-studio/licenses/rust-libraries.txt'
