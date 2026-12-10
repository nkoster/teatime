#!/bin/sh
set -eu

export CARGO_INCREMENTAL=0
export CARGO_PROFILE_DEV_DEBUG=0
export CARGO_PROFILE_TEST_DEBUG=0
# Keep private fixture paths within the shorter BSD Unix socket address limit.
export TMPDIR=/tmp

cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --workspace --all-targets --no-default-features -- -D warnings
cargo build --locked --workspace
cargo test --locked --workspace
cargo test --locked --workspace --no-default-features
cargo build --locked --workspace --release
sh packaging/package.sh "${CARGO_TARGET_DIR:-target}/release" target/packages
cargo build --locked --release -p teatime --no-default-features
