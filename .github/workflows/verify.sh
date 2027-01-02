#!/bin/sh
set -eu

export CARGO_INCREMENTAL=0
export CARGO_PROFILE_DEV_DEBUG=0
export CARGO_PROFILE_TEST_DEBUG=0
# Keep private fixture paths within the shorter BSD Unix socket address limit.
export TMPDIR=/tmp

stage="${1:-all}"
native_dir="${2:-}"
target_dir="${CARGO_TARGET_DIR:-target}"
release_dir="$target_dir/release"

verify_linux_musl_binary() {
    program=$1
    musl_bin=$2
    desktop_bin=$3
    expected_machine=$4

    if [ ! -f "$musl_bin" ] || [ ! -x "$musl_bin" ]; then
        printf 'Missing executable musl binary: %s\n' "$musl_bin" >&2
        exit 1
    fi

    header=$(LC_ALL=C readelf --wide -h "$musl_bin")
    machine=$(printf '%s\n' "$header" | awk -F: '/^[[:space:]]*Machine:/ { sub(/^[[:space:]]+/, "", $2); sub(/[[:space:]]+$/, "", $2); print $2 }')
    if [ "$machine" != "$expected_machine" ]; then
        printf 'Unexpected ELF machine for %s: got %s, expected %s\n' "$musl_bin" "$machine" "$expected_machine" >&2
        exit 1
    fi

    segments=$(LC_ALL=C readelf --wide -l "$musl_bin")
    if printf '%s\n' "$segments" | awk '$1 == "INTERP" { found = 1 } END { exit !found }'; then
        printf 'Musl binary %s must not have a PT_INTERP segment\n' "$musl_bin" >&2
        exit 1
    fi

    dynamic=$(LC_ALL=C readelf --wide -d "$musl_bin")
    if printf '%s\n' "$dynamic" | awk '$2 == "(NEEDED)" { found = 1 } END { exit !found }'; then
        printf 'Musl binary %s must not have NEEDED shared library entries\n' "$musl_bin" >&2
        exit 1
    fi

    musl_version=$("$musl_bin" --version)
    desktop_version=$("$desktop_bin" --version)
    if ! printf '%s\n' "$musl_version" | grep -Eq "^${program} [0-9]+\\.[0-9]+\\.[0-9]+ protocol [0-9]+$"; then
        printf 'Unexpected version output from %s: %s\n' "$musl_bin" "$musl_version" >&2
        exit 1
    fi
    if [ "$musl_version" != "$desktop_version" ]; then
        printf 'Version mismatch for %s: musl=%s desktop=%s\n' "$program" "$musl_version" "$desktop_version" >&2
        exit 1
    fi
}

verify_linux_musl() {
    arch=$(uname -m)
    case "$arch" in
        x86_64)
            musl_target=x86_64-unknown-linux-musl
            elf_machine='Advanced Micro Devices X86-64'
            if command -v musl-gcc >/dev/null 2>&1; then
                export CC_x86_64_unknown_linux_musl="${CC_x86_64_unknown_linux_musl:-musl-gcc}"
            fi
            ;;
        aarch64)
            musl_target=aarch64-unknown-linux-musl
            elf_machine='AArch64'
            if command -v musl-gcc >/dev/null 2>&1; then
                export CC_aarch64_unknown_linux_musl="${CC_aarch64_unknown_linux_musl:-musl-gcc}"
            fi
            ;;
        *)
            printf 'Unsupported Linux architecture for musl build: %s\n' "$arch" >&2
            exit 1
            ;;
    esac

    cargo build --locked --workspace --release --no-default-features --target "$musl_target"
    musl_dir="$target_dir/$musl_target/release"
    verify_linux_musl_binary teatime "$musl_dir/teatime" "$release_dir/teatime" "$elf_machine"
    verify_linux_musl_binary teatimed "$musl_dir/teatimed" "$release_dir/teatimed" "$elf_machine"
}

run_build_and_test() {
    cargo fmt --all -- --check
    cargo clippy --locked --workspace --all-targets -- -D warnings
    cargo clippy --locked --workspace --all-targets --no-default-features -- -D warnings
    cargo build --locked --workspace
    cargo test --locked --workspace
    cargo test --locked --workspace --no-default-features
    cargo build --locked --workspace --release
    python3 .github/workflows/test_docs.py
    if [ "$(uname -s)" = Linux ]; then
        verify_linux_musl
    fi
}

run_linux_package_checks() {
    binaries_dir=$1
    native_artifacts=${2:-}
    arch=$(uname -m)
    version=$("$binaries_dir/teatime" --version | awk '{print $2}')
    TEATIME_TEST_PACKAGE="target/packages/teatime-$version-linux-$arch.tar.gz" \
        TEATIME_TEST_MUSL_PACKAGE="target/packages/teatime-$version-linux-$arch-musl.tar.gz" \
        python3 packaging/linux/test_installer.py
    python3 -B packaging/linux/test_candidate.py
    if [ -n "$native_artifacts" ]; then
        python3 packaging/linux/candidate.py record target/packages \
            --native-artifacts "$native_artifacts" --require-all-musl
    else
        python3 packaging/linux/candidate.py record target/packages
    fi
}

case "$stage" in
    build)
        run_build_and_test
        if [ "$(uname -s)" = Linux ]; then
            arch=$(uname -m)
            python3 packaging/linux/candidate.py record-native \
                "$release_dir" \
                "$target_dir/$arch-unknown-linux-musl/release" \
                target/native-artifacts \
                --run-id "${GITHUB_RUN_ID:-}" \
                --run-attempt "${GITHUB_RUN_ATTEMPT:-}"
        fi
        cargo build --locked --release -p teatime --no-default-features
        ;;
    package)
        if [ "$(uname -s)" != Linux ]; then
            printf 'The package stage is only supported on Linux\n' >&2
            exit 1
        fi
        if [ -z "$native_dir" ]; then
            printf 'Usage: %s package <native-artifacts-dir>\n' "$0" >&2
            exit 1
        fi
        arch=$(uname -m)
        python3 packaging/linux/candidate.py verify-native "$native_dir" \
            --arch "$arch" \
            --run-id "${GITHUB_RUN_ID:-}" \
            --run-attempt "${GITHUB_RUN_ATTEMPT:-}"
        rm -rf target/packages
        TEATIME_REQUIRE_ALL_MUSL=1 \
            TEATIME_MUSL_X86_64_DIR="$native_dir/teatime-native-linux-x86_64/musl" \
            TEATIME_MUSL_AARCH64_DIR="$native_dir/teatime-native-linux-aarch64/musl" \
            sh packaging/package.sh "$native_dir/teatime-native-linux-$arch/desktop" target/packages
        run_linux_package_checks "$native_dir/teatime-native-linux-$arch/desktop" "$native_dir"
        ;;
    all)
        run_build_and_test
        rm -rf target/packages
        sh packaging/package.sh "$release_dir" target/packages
        if [ "$(uname -s)" = Linux ]; then
            run_linux_package_checks "$release_dir"
        fi
        cargo build --locked --release -p teatime --no-default-features
        ;;
    *)
        printf 'Unknown verify.sh stage: %s (expected build, package, or all)\n' "$stage" >&2
        exit 1
        ;;
esac
