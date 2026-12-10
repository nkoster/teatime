#!/bin/sh
set -eu

repo=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
version=$1
case "$version" in
    ""|*[!0-9.]*) printf 'Invalid release version: %s\n' "$version" >&2; exit 1 ;;
esac
output=$2
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
trap 'exit 1' HUP INT TERM

source="teatime-$version"
port="$stage/teatime-port/teatime"
mkdir -p "$port" "$stage/$source/fuzz" "$output"
cp -R "$repo/crates" "$repo/docs" "$repo/packaging" "$repo/.github" \
    "$repo/Cargo.toml" "$repo/Cargo.lock" "$repo/Makefile" "$repo/LICENSE" \
    "$repo/README.md" "$repo/AGENTS.md" "$repo/PROJECT.md" "$repo/ROADMAP.md" "$stage/$source"
cp -R "$repo/fuzz/Cargo.toml" "$repo/fuzz/fuzz_targets" "$repo/fuzz/seeds" "$stage/$source/fuzz"
tar -C "$stage" -czf "$output/$source.tar.gz" "$source"

cp "$repo/packaging/freebsd/Makefile" "$repo/packaging/freebsd/pkg-descr" \
    "$repo/packaging/freebsd/pkg-plist" "$port"
printf 'DISTVERSION=\t%s\n' "$version" > "$port/Makefile.release"
# Cargo.lock lists registry sources with names and versions on separate lines.
# Fail on unknown sources so the ports recipe cannot silently omit dependencies.
awk -F '"' '
    /^\[\[package\]\]/ { name = version = "" }
    /^name = / { name = $2 }
    /^version = / { version = $2 }
    $1 == "source = " && $2 == "registry+https://github.com/rust-lang/crates.io-index" {
        printf "CARGO_CRATES+=\t%s-%s\n", name, version
        next
    }
    /^source = / { print "Unsupported port dependency: " $2 > "/dev/stderr"; exit 1 }
' "$repo/Cargo.lock" > "$port/Makefile.crates"
tar -C "$stage" -czf "$output/$source-freebsd-port.tar.gz" teatime-port
