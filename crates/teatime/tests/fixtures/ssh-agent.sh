#!/bin/sh
# Run as an unprivileged Linux user with OpenSSH client and server installed.
# cargo build -p teatime && sh crates/teatime/tests/fixtures/ssh-agent.sh
set -eu
umask 077
test "$(id -u)" != 0
client=$(realpath "${1:-target/debug/teatime}")
test -x "$client"
dir=$(mktemp -d /tmp/teatime-ssh.XXXXXXXX)
server=
cleanup() {
    if [ -n "$server" ]; then
        kill "$server" 2>/dev/null || true
        wait "$server" || true
    fi
    rm -rf -- "$dir"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
cd "$dir"
unset TEATIME_SOCKET SSH_AUTH_SOCK SSH_AGENT_PID
export XDG_RUNTIME_DIR="$dir" XDG_CONFIG_HOME="$dir/config" XDG_STATE_HOME="$dir/state"
export XDG_CACHE_HOME="$dir/cache"
ln -s "$client" client
./client server run </dev/null &
server=$!

# sshd serves one connection over pipes. No listener or user SSH config is needed.
ssh-keygen -q -t ed25519 -N '' -f host
ssh-keygen -q -t ed25519 -N '' -f user
printf 'fixture %s\n' "$(cat host.pub)" >known_hosts
cat >sshd_config <<EOF
HostKey $dir/host
AuthorizedKeysFile $dir/user.pub
# The private fixture lives under the shared /tmp directory.
StrictModes no
AuthenticationMethods publickey
AllowAgentForwarding yes
PermitUserRC no
ForceCommand /bin/sh $dir/check
EOF
cat >check <<EOF
set -eu
if [ "\$SSH_ORIGINAL_COMMAND" = control ]; then
    test -S "\${SSH_AUTH_SOCK:-}"
    exit
fi
if [ -n "\${SSH_AUTH_SOCK:-}" ]; then
    echo "Teatime forwarded the agent socket" >&2
    exit 1
fi
export XDG_RUNTIME_DIR=$dir XDG_CONFIG_HOME=$dir/config XDG_STATE_HOME=$dir/state
export XDG_CACHE_HOME=$dir/cache
exec $dir/client --no-autostart proxy
EOF
cat >ssh_config <<EOF
ProxyCommand env -u SSH_AUTH_SOCK /usr/sbin/sshd -i -e -f $dir/sshd_config
UserKnownHostsFile $dir/known_hosts
GlobalKnownHostsFile /dev/null
StrictHostKeyChecking yes
BatchMode yes
IdentityFile $dir/user.pub
IdentitiesOnly yes
ForwardAgent yes
EOF
cat >ssh <<EOF
#!/bin/sh
exec /usr/bin/ssh -F $dir/ssh_config "\$@"
EOF
chmod 700 ssh
export PATH="$dir:$PATH"

# Only the disposable agent can authenticate. Confirm the same configuration
# forwards its socket for plain ssh before testing Teatime's override.
timeout 20s ssh-agent -a "$dir/agent" /bin/sh -eu <<'EOF'
ssh-add -q user
rm user
ssh fixture control
./client remote test fixture
EOF
