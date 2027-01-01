#!/bin/sh
# Linux only. Cargo runs as the invoking user. Only the test executable
# is mounted in the container, and both test processes run without privileges.
set -eu
if [ "$#" -eq 0 ]; then
    runner=$(realpath "$0")
    exec cargo test --locked -p teatime --bin teatime \
        --config "target.'cfg(target_os = \"linux\")'.runner = ['sh', '$runner']" \
        -- --ignored --exact control::account_isolation::two_uids
fi

binary=$(realpath "$1")
shift
# A stale exact filter would otherwise report success with zero tests.
"$binary" "$@" --list | grep -q ': test$'
exec docker run --rm --network none --read-only --security-opt no-new-privileges \
    --cap-drop ALL --cap-add SETUID --cap-add SETGID \
    --mount "type=bind,src=$binary,dst=/test,readonly" \
    --tmpfs /fixture:uid=10001,gid=10001,mode=0710,size=1m,noexec,nosuid,nodev \
    gcc:14@sha256:3ae7320d7dd41f446a48930e1edf4e7a41c7be5ae43a5ddbf017c53fe6495738 \
    sh -eu -c '
        # The shared group lets the owner relax only the fixture permissions.
        umask 077
        run_as() {
            uid=$1
            shift
            setpriv --reuid="$uid" --regid=10001 --clear-groups /test "$@"
        }
        run_as 10001 "$@" &
        owner=$!
        run_as 10002 "$@"
        wait "$owner"
    ' fixture "$@"
