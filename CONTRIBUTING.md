# Contributing

## Get Started

This is a Rust project, so [rustup](https://rustup.rs/) is the best place to start.

This is a pure rust project, so only `cargo` is needed.

- `cargo check` to analyze the current package and report errors.
- `cargo build` to compile the current package.
- `cargo clippy` to catch common mistakes and improve code.
- `cargo test` to run unit tests.
- `cargo bench -p hive_metastore --no-run --features __internal` to compile the wire codec benchmarks without running them.
- `cargo fuzz build --fuzz-dir fuzz` to compile the offline wire, framing, SASL, and parser fuzz targets.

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

CI reads the latest non-yanked stable version of each crate from the crates.io
sparse index and checks the current API against that published baseline. The
companion is currently unpublished: the job reports that explicitly and starts
checking it automatically after its first stable release. A registry error fails
the job instead of being treated as an absent crate.

When the current version equals the published baseline, the job applies the
promised patch policy with `--release-type patch`. When the versions differ,
`cargo-semver-checks` applies the actual version transition. The planned
`0.3.0 -> 0.4.0` change is the allowed `0.x` breaking bump, so the unpublished
`0.4` API is checked against the released `0.3` API as that transition.
