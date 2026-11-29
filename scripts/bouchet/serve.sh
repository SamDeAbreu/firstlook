#!/usr/bin/env bash
# Show FirstLook in your laptop's web browser, with the data staying on
# Bouchet. Run this on a Bouchet login node:
#
#   bash serve.sh ~/project_pi_PI_NETID/run1 [MORE PATHS...]
#
# It starts `firstlook serve` for those files and directories (nothing else
# can be opened) inside a Slurm job, waits for it, and prints the one SSH
# command to run on your laptop and the address to open there. Only the
# paths given are served, and every request needs the random token in the
# address.
#
# Options (before the paths):
#   --time H:MM:SS     job time limit             (default 2:00:00)
#   --cpus N           CPUs                       (default 4)
#   --mem SIZE         memory, e.g. 16G           (default 16G)
#   --partition NAME   Slurm partition            (default devel; see below)
#   --account NAME     Slurm account, if your group bills to one
#   --node-port        listen on the compute node's cluster address instead
#                      of 127.0.0.1 (see "How the laptop reaches the job")
#   --login            no job: serve from this login node (quick looks at
#                      small files only; YCRC asks for no heavy work here)
#
# Partitions: YCRC's Bouchet page (https://docs.ycrc.yale.edu/clusters/bouchet/)
# lists `devel` for interactive work (6 hours at most) and `day` (1 day).
# Check it for current limits.
#
# How the laptop reaches the job. `firstlook serve` listens on 127.0.0.1 of
# the compute node, so the laptop's SSH tunnel has to end on that node:
# `ssh -J LOGIN NETID@NODE`. That needs Bouchet to accept SSH to a node while
# your job runs there, which many Slurm clusters allow but which has not
# been confirmed for Bouchet: if the printed command is refused, use
# --node-port. With --node-port the server listens on the
# node's cluster address and the tunnel goes through the login node; anyone
# on the cluster network could then reach the port, but without the token
# (256 random bits, in the address only you see) they get nothing.
set -euo pipefail

# --- Settings you may need to change ------------------------------------
# Your laptop's SSH name for Bouchet (the `Host` line in ~/.ssh/config).
LAPTOP_SSH_HOST=${LAPTOP_SSH_HOST:-bouchet}
# The port on your laptop (any free one).
LOCAL_PORT=${LOCAL_PORT:-8765}
# Where firstlook is (scripts/bouchet/install.sh, or the desktop app's upload).
FIRSTLOOK=${FIRSTLOOK:-$HOME/.local/bin/firstlook}
# --------------------------------------------------------------------------

time=2:00:00 cpus=4 mem=16G partition=devel account= mode=jump
while [[ $# -gt 0 ]]; do
    case $1 in
        --time) time=$2; shift 2 ;;
        --cpus) cpus=$2; shift 2 ;;
        --mem) mem=$2; shift 2 ;;
        --partition) partition=$2; shift 2 ;;
        --account) account=$2; shift 2 ;;
        --node-port) mode=node; shift ;;
        --login) mode=login; shift ;;
        -h|--help) sed -n '2,40p' "$0"; exit 0 ;;
        --) shift; break ;;
        -*) echo "unknown option $1 (see --help)" >&2; exit 2 ;;
        *) break ;;
    esac
done
[[ $# -ge 1 ]] || { echo "give the files or directories to serve (see --help)" >&2; exit 2; }
[[ -x $FIRSTLOOK ]] || { echo "$FIRSTLOOK not found: install FirstLook first (scripts/bouchet/install.sh)" >&2; exit 1; }
paths=()
for p in "$@"; do
    [[ -e $p ]] || { echo "$p does not exist" >&2; exit 1; }
    paths+=("$(cd "$(dirname "$p")" && pwd)/$(basename "$p")")
done

state=$HOME/.firstlook
mkdir -p "$state"
chmod 700 "$state"
info=$state/serve-$$.info
rm -f "$info"
# The info file holds the token: never leave it behind.
trap 'rm -f "$info"' EXIT
user=${USER:-$(id -un)}
bind=127.0.0.1
[[ $mode == node ]] && bind=0.0.0.0

print_how() {
    local host port url
    host=$(sed -n 's/^host=//p' "$info")
    port=$(sed -n 's/^port=//p' "$info")
    url=$(sed -n 's/^url=//p' "$info" | sed "s|http://[^/]*/|http://127.0.0.1:$LOCAL_PORT/|")
    echo
    echo "On your laptop, run this and leave it running (PowerShell or a terminal):"
    case $mode in
        jump) echo "  ssh -N -L $LOCAL_PORT:127.0.0.1:$port -J $LAPTOP_SSH_HOST $user@$host" ;;
        node) echo "  ssh -N -L $LOCAL_PORT:$host:$port $LAPTOP_SSH_HOST" ;;
        login)
            echo "  ssh -N -L $LOCAL_PORT:127.0.0.1:$port -o HostName=$(hostname -f) $LAPTOP_SSH_HOST"
            echo "  (this login node by name; if your laptop cannot resolve it, drop the -o option and"
            echo "  retry until the tunnel lands on this login node)"
            ;;
    esac
    echo "Then open this address in your browser (keep it to yourself: it holds the access token):"
    echo "  $url"
}

if [[ $mode == login ]]; then
    echo "Serving from the login node $(hostname); stop with Ctrl+C."
    "$FIRSTLOOK" serve --info-file "$info" "${paths[@]}" >/dev/null &
    pid=$!
    trap 'kill $pid 2>/dev/null; rm -f "$info"' EXIT INT TERM
    for _ in $(seq 100); do [[ -s $info ]] && break; sleep 0.2; done
    [[ -s $info ]] || { echo "firstlook serve did not start" >&2; exit 1; }
    print_how
    wait $pid
    exit
fi

args=(--job-name=firstlook-serve --partition="$partition" --time="$time"
      --nodes=1 --ntasks=1 --cpus-per-task="$cpus" --mem="$mem"
      --output="$state/serve-%j.log")
[[ -n $account ]] && args+=(--account="$account")
job=$(sbatch --parsable "${args[@]}" --wrap \
    "exec $(printf '%q ' "$FIRSTLOOK" serve --bind "$bind" --cache-mb 4096 --info-file "$info" "${paths[@]}")")
job=${job%%;*}
echo "Submitted Slurm job $job ($partition, $time). Waiting for it to start…"
while [[ ! -s $info ]]; do
    st=$(squeue -h -j "$job" -o '%T %r' 2>/dev/null || true)
    if [[ -z $st ]]; then
        echo "The job ended before the server started; see $state/serve-$job.log" >&2
        exit 1
    fi
    printf '\r  %s        ' "$st"
    sleep 3
done
printf '\r'
print_how
echo
echo "The server runs until the job's time limit. Stop it earlier with: scancel $job"
