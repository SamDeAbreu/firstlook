#!/usr/bin/env bash
# Start a throwaway OpenSSH server on 127.0.0.1:2222 that behaves like a
# Yale cluster login: a public key AND a second keyboard-interactive factor
# (a PAM password stands in for Duo), a chatty login shell, and a fake
# `srun` that prints Slurm's queue/allocation messages. Used by
# crates/desktop/tests/ssh.rs (run with FIRSTLOOK_SSH_TEST=1).
#
# Usage (as root, in a disposable container): scripts/dev/local-sshd.sh DIR
# DIR receives the client key (id_ed25519) and an ssh config.
set -euo pipefail
dir="${1:-/tmp/firstlook-sshd}"
mkdir -p "$dir" /run/sshd
user=flremote
id "$user" >/dev/null 2>&1 || useradd -m -s /bin/bash "$user"
echo "$user:duo-stand-in" | chpasswd
# The client key.
[ -f "$dir/id_ed25519" ] || ssh-keygen -q -t ed25519 -N "" -f "$dir/id_ed25519"
home=$(getent passwd "$user" | cut -d: -f6)
mkdir -p "$home/.ssh"
cp "$dir/id_ed25519.pub" "$home/.ssh/authorized_keys"
chmod 700 "$home/.ssh"; chmod 600 "$home/.ssh/authorized_keys"
# A login shell that prints noise to stdout (the agent marker skips it).
echo 'echo "Welcome to the FirstLook test cluster"' > "$home/.bash_profile"
chown -R "$user:$user" "$home"
# Fake srun: drop options, report like Slurm on stderr, run the command.
cat > /usr/local/bin/srun <<'SRUN'
#!/bin/bash
echo "srun: job 4242 queued and waiting for resources" >&2
sleep 1
echo "srun: job 4242 has been allocated resources" >&2
while [[ "${1:-}" == --* ]]; do shift; done
export SLURM_JOB_ID=4242
exec "$@"
SRUN
chmod 755 /usr/local/bin/srun
# Host keys and server config.
[ -f "$dir/ssh_host_ed25519_key" ] || ssh-keygen -q -t ed25519 -N "" -f "$dir/ssh_host_ed25519_key"
cat > "$dir/sshd_config" <<CONF
Port 2222
ListenAddress 127.0.0.1
HostKey $dir/ssh_host_ed25519_key
PidFile $dir/sshd.pid
UsePAM yes
PubkeyAuthentication yes
KbdInteractiveAuthentication yes
PasswordAuthentication no
AuthenticationMethods publickey,keyboard-interactive
AllowUsers $user
CONF
cat > "$dir/config" <<CONF
Host testcluster
    HostName 127.0.0.1
    Port 2222
    User $user
    IdentityFile $dir/id_ed25519
    UserKnownHostsFile $dir/known_hosts
CONF
[ -f "$dir/sshd.pid" ] && kill "$(cat "$dir/sshd.pid")" 2>/dev/null || true
/usr/sbin/sshd -f "$dir/sshd_config"
# Let the invoking (sudo) user read the client key and config.
if [ -n "${SUDO_USER:-}" ]; then
  chown "$SUDO_USER" "$dir" "$dir/id_ed25519" "$dir/id_ed25519.pub" "$dir/config"
fi
echo "sshd on 127.0.0.1:2222; config in $dir/config"
