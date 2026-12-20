# Contributing

Issues and pull requests are welcome.

## Building and testing

See "Build from source" in the README. Before sending a change:

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The device and MCP tests run against a simulated DPS-150 on a
pseudo-terminal (`dps150-device`'s `testing` feature) and only run on Unix. To try
the app without a power supply, run the simulator on one end of a pty pair
and connect the app to the other:

```sh
socat pty,raw,echo=0,link=/tmp/ttyDPS pty,raw,echo=0,link=/tmp/ttySIM &
python3 tools/sim_dps150.py /tmp/ttySIM 8      # an 8 Ω load
cargo run -p dps150-studio                     # then connect to /tmp/ttyDPS
```

To try the MCP server by hand, `npx @modelcontextprotocol/inspector
target/debug/dps150-studio mcp` lists its tools and calls them. Point it at the
simulator with `--port /tmp/ttyDPS --direct`.

## Protocol changes

`crates/dps150-protocol` holds what is known about the wire format. When you
add a register or field, say where the knowledge comes from (a public
document, or a capture from your own device) and add a test with the bytes.
Do not contribute code or text taken from other programs or documentation
without naming the source.

## Translations

Texts live in `crates/dps150-studio/locales/app.yml`, every key in every
language. After adding or changing a text in Chinese, Japanese or Korean, run
`tools/subset_cjk.sh` to rebuild the font subset with the new characters
(needs Docker).

## Releases

Pushing a tag `v<version>` builds the Linux and Windows archives, signs them
with [zipsign](https://github.com/Kijewski/zipsign) and drafts a GitHub
release with a `SHA256SUMS` file. The signing key is the repository secret
`UPDATE_SIGNING_KEY` (the private key file, base64-encoded); the app trusts
only the matching public key in `crates/dps150-studio/assets/update-key.pub`.
An unsigned archive is refused by the updater, so the release fails without
the secret.

## Dependencies

After adding or updating a dependency, run `tools/licenses.sh` to regenerate
the license list shown in the app (needs the Docker build image, which has
`cargo-about`). CI checks that it is current.
