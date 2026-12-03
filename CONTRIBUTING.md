# Contributing

## Get Started

This is a Rust project, so [rustup](https://rustup.rs/) is the best place to start.

This is a pure rust project, so only `cargo` is needed.

- `cargo check` to analyze the current package and report errors.
- `cargo build` to compile the current package.
- `cargo clippy` to catch common mistakes and improve code.
- `cargo test` to run unit tests.
- `cargo bench` to run benchmark tests.

## Toolchains

No `rust-toolchain.toml` is committed, so a local beta, nightly, or MSRV
toolchain is not overridden. CI installs `stable`, `beta`, and `1.85.0`
explicitly; select the same version with `cargo +<toolchain>` when reproducing a
CI result.

## Checks

CI runs formatting, clippy and tests with `--no-default-features`,
`hive_metastore/tls`, and `--all-features`, the 1.85 MSRV, Miri on the pure-Rust
wire tests, `cargo-deny`, package assembly, and an archive build outside the
checkout. Run the parts that cover your change before opening a pull request.

## Semantic version checks

The published `0.3` API is intentionally incompatible with `0.4`. The semver
job therefore compares each branch or pull request with its merge base (or the
previous `main` commit on a push), not with the crates.io `0.3.0` release.
Changes within the current `0.4` line must remain patch-compatible. A
deliberate `0.x` breaking release must bump the minor version, which the same
check accepts as the next breaking release.
