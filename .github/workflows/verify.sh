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
python3 .github/workflows/test_docs.py
sh packaging/package.sh "${CARGO_TARGET_DIR:-target}/release" target/packages
if [ "$(uname -s)" = Linux ]; then
    version=$("${CARGO_TARGET_DIR:-target}/release/teatime" --version | awk '{print $2}')
    TEATIME_TEST_PACKAGE="target/packages/teatime-$version-linux-$(uname -m).tar.gz" \
        python3 packaging/linux/test_installer.py
    python3 -B packaging/linux/test_candidate.py
    python3 packaging/linux/candidate.py record target/packages
fi
cargo build --locked --release -p teatime --no-default-features
