# rumbo: agent guide

rumbo is a general agent harness, being rebuilt in Rust one layer at a
time. Before changing anything, read the docs for the area you touch; they
hold the design and the rules a change must not break:

- [docs/architecture.md](docs/architecture.md): the layers, the parts of
  each, and "Rules the design depends on". Read it first.
- [docs/glossary.md](docs/glossary.md): the terms.
- [docs/protocol.md](docs/protocol.md): the Agent Provider Protocol.
- [docs/frontend-protocol.md](docs/frontend-protocol.md): the Agent Frontend
  Protocol.
- [docs/extension-protocol.md](docs/extension-protocol.md): the Agent
  Extension Protocol.
- [docs/plugins.md](docs/plugins.md): what a plugin is, and how to write one.

## Commands

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --target x86_64-unknown-linux-gnu -- -D warnings
cargo clippy --workspace --all-targets --target aarch64-apple-darwin -- -D warnings    # it builds for every system it runs on
cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings
cargo test --workspace
cargo build --workspace --release
```

`make check` runs them all. `rust-toolchain.toml` names the targets, so
rustup installs them by itself.
