# FirstLook on Bouchet (Yale)

The steps are the same from a Mac, with two differences: your SSH key and config live in `~/.ssh/` (make the key with the same `ssh-keygen` command in Terminal, and run `ssh-add --apple-use-keychain ~/.ssh/id_ed25519` to keep its passphrase in the keychain), and you install `FirstLook.app` instead of the Windows installer (see [Install](INSTALL.md)).

FirstLook runs on your laptop and the data stays on Bouchet. The app opens one SSH connection to the login node and starts `firstlook agent` on a compute node through Slurm. The agent reads the files next to the data and sends back only the tiles and series you look at. Nothing is copied to your laptop unless you export it (**File → View → Export view… → Data**).

Bouchet facts below come from YCRC's documentation ([Bouchet](https://docs.ycrc.yale.edu/clusters/bouchet/), [SSH](https://docs.ycrc.yale.edu/clusters-at-yale/access/ssh/), [MFA](https://docs.ycrc.yale.edu/clusters-at-yale/access/mfa/), [VPN](https://docs.ycrc.yale.edu/clusters-at-yale/access/vpn/)). Check those pages if something has changed. Values in `CAPITALS` are yours to fill in.

## Once

1. **Get a Bouchet account** through YCRC (see [Accounts](https://docs.ycrc.yale.edu/clusters-at-yale/access/accounts/)).
2. **Make an SSH key** on Windows. In PowerShell (Windows 10 and 11 include OpenSSH):

   ```powershell
   ssh-keygen -t ed25519
   ```

   Press Enter to accept `C:\Users\YOU\.ssh\id_ed25519`, and choose a passphrase. A key you already use with PuTTY or MobaXterm (`.ppk`) also works.
3. **Upload the public key** (`id_ed25519.pub`) at [sshkeys.ycrc.yale.edu](https://sshkeys.ycrc.yale.edu/). YCRC says it can take a few minutes to reach the cluster.
4. **Add Bouchet to your SSH config.** Create or edit `C:\Users\YOU\.ssh\config` (no file extension):

   ```text
   Host bouchet
       HostName bouchet.ycrc.yale.edu
       User YOUR_NETID
       IdentityFile ~/.ssh/id_ed25519
   ```

   FirstLook reads this file, so `bouchet` appears in its host list, and plain `ssh bouchet` works in PowerShell too.
5. **Optional: avoid typing the key passphrase.** Start the OpenSSH agent once (as administrator: `Get-Service ssh-agent | Set-Service -StartupType Automatic; Start-Service ssh-agent`), then run `ssh-add`. FirstLook uses the agent, or Pageant if you use PuTTY.
6. **Get FirstLook.** Download `FirstLook-Setup-VERSION-x86_64.exe` from the [releases](https://github.com/SamDeAbreu/nc-dataview/releases), or, between releases, from the latest successful [CI run](https://github.com/SamDeAbreu/nc-dataview/actions/workflows/ci.yml) (signed in to GitHub: open the run, then **Artifacts → firstlook-windows-installer**; GitHub wraps it in a zip). Run it (no administrator rights needed) and start FirstLook from the Start menu. The installer also holds `firstlook-linux-x86_64`, the build FirstLook installs on Bouchet for you. If you prefer not to install, the zip `firstlook-windows-x86_64` has the same files; keep them in the same folder.

## Each session

1. **Off campus, connect to the Yale VPN** first (Cisco AnyConnect/Secure Client to `access.yale.edu`). Without it the connection times out, and FirstLook says so.
2. **Start FirstLook** and click **File → View → Open remote…**. The connection's state shows in the bottom-right corner of the status bar; click it to browse, reconnect or disconnect.
3. **Host**: choose `bouchet` from the list.
4. **Where should the agent run?** Keep *On a compute node: start a Slurm job now*. YCRC allows interactive jobs only in the `devel` partition, which is FirstLook's default. Its limits are 6 hours, 4 CPUs, 60 GB of memory and 2 jobs per user. The defaults (4 hours, 4 CPUs, 16G) fit these. Fill in **Account** only if your group asks you to.
5. Click **Connect** and answer the prompts in the app:
   - the first time, confirm Bouchet's host key (FirstLook saves it to `~/.ssh/known_hosts`);
   - your key passphrase, unless the agent has your key;
   - **Duo**: click **Send Duo Push** and approve on your phone, or type a passcode.
6. **The first time**, FirstLook offers to install itself on Bouchet. Click **Upload and continue**: it uploads the Linux build to `~/.local/bin/firstlook` in your home directory (about 30 MB, no root needed). Later connections check the version and only offer to update when the app is newer.
7. The status reads *Slurm job N is waiting for resources* while `devel` is busy, then *Connected to NODE (job N)*. The file browser opens on your home directory. Go to your data (for example `~/project_pi_PI_NETID/` or `~/scratch_pi_PI_NETID/`, YCRC's shortcuts to your group's storage) and double-click a file.

Remote files work like local ones: maps, time steps, picked series and area means. The agent builds tiles on the compute node with its own cache (4 GB by default, under **Advanced**). The bottom bar shows the round-trip time. If the connection drops (Wi-Fi, VPN, sleep), FirstLook reconnects by itself and your open files come back. When the Slurm job ends, FirstLook says why (time limit, cancelled, preempted). **Reconnect** in the Remote menu starts a new job. **Disconnect** ends the job.

## Longer sessions

`devel` jobs last at most 6 hours. For longer work, submit a batch job that holds an allocation, then attach FirstLook to it:

1. Copy [`scripts/bouchet/agent-job.sh`](../scripts/bouchet/agent-job.sh) to Bouchet. Edit the time, CPUs, memory and, if needed, `--account`. It uses the `day` partition: 1 day maximum, or `week` for up to 7 days.
2. On the login node: `sbatch agent-job.sh`. Note the job id (or find it with `squeue --me`).
3. In FirstLook's connect dialog, choose *Inside a Slurm job I already have running* and enter the job id. The agent runs as an extra step inside that job (`srun --jobid=N --overlap`, as YCRC documents for attaching to a running job). You can disconnect and reconnect as often as you like while the job runs.
4. `scancel JOBID` when you are done. The job also ends at its time limit.

## If something goes wrong

| Message | What to do |
|---|---|
| *timed out connecting … Yale VPN* | Connect to the VPN, or check `ssh bouchet` in PowerShell. |
| *Permission denied (publickey)* | Upload the key at sshkeys.ycrc.yale.edu, wait a few minutes, check `IdentityFile`. |
| *host key changed* | FirstLook refuses to connect. Check YCRC's announcements before removing the old line from `~/.ssh/known_hosts`. |
| Job waits for a long time | `devel` is busy, or you already have 2 jobs there (`squeue --me`). Wait, cancel a job, or use a batch job as above. |
| `GLIBC_2.xx not found`, or the install offer keeps coming back | The Linux build needs glibc 2.28 or newer (RHEL/Rocky 8 and later). YCRC does not document Bouchet's OS version; please report the message. |
| Anything else | The error shows the last lines the agent or Slurm printed. On Bouchet, `~/.local/bin/firstlook info FILE` prints what the agent sees in a file. |

Running the agent on a login node (*On the login node*) is meant only for quick looks at small files: YCRC asks users not to run heavy work there.

## The desktop app on Bouchet

You can also run the whole app on Bouchet, for example in a remote desktop from YCRC's Open OnDemand web portal, when you are away from your laptop. The laptop route above is faster to draw, because the app then uses your laptop's GPU.

1. Install it once. Get `firstlook-linux-x86_64.tar.gz` from the [releases](https://github.com/SamDeAbreu/nc-dataview/releases) or a CI run's `firstlook-linux-x86_64` artifact, copy it to Bouchet (for example `scp firstlook-linux-x86_64.tar.gz bouchet:`), then on Bouchet:

   ```bash
   tar xzf firstlook-linux-x86_64.tar.gz
   bash firstlook/install.sh
   ```

   This puts `firstlook` and a launcher, `firstlook-gui`, in `~/.local/bin`, and adds FirstLook to the desktop's application menu. Set `PREFIX` to install elsewhere. Once there is a release, `bash install.sh --download` on a login node fetches it directly (compute nodes may have no internet access).
2. Start a remote desktop session from Open OnDemand. YCRC's Open OnDemand documentation gives the portal's address and the name of its desktop app.
3. In the desktop's terminal: `~/.local/bin/firstlook-gui ~/project_pi_PI_NETID/run1.nc` (or pick FirstLook from the menu).

`firstlook-gui` draws with OpenGL, which works without a GPU through Mesa's software renderer: 3-D volumes are slower than on a laptop, but maps and line plots are fine. On a GPU node, `WGPU_BACKEND=vulkan firstlook-gui` uses the GPU instead. If the window does not open, run `firstlook-gui` from a terminal and report the last lines it prints.

## In a web browser

The desktop app above is the fastest way to work. When you cannot install it, FirstLook can also run in your laptop's web browser while the data stays on Bouchet. You need FirstLook on Bouchet (step 1 of [the desktop app on Bouchet](#the-desktop-app-on-bouchet)) and a browser with WebGPU or WebGL 2.

1. On a Bouchet login node, start a server for the files or directories you want to look at. Nothing else can be opened through it.

   ```bash
   bash ~/firstlook/serve.sh ~/project_pi_PI_NETID/run1
   ```

   `serve.sh` (in the Linux tarball, or [`scripts/bouchet/serve.sh`](../scripts/bouchet/serve.sh)) submits a Slurm job on `devel` (2 hours, 4 CPUs, 16 GB by default; see `--help` for `--time`, `--cpus`, `--mem`, `--partition` and `--account`). It waits for the job to start, then prints two things.
2. On your laptop, run the `ssh -N -L 8765:… -J bouchet …` command it printed, in PowerShell or a terminal, and leave it running. It forwards a port on your laptop to the server on the compute node. Duo asks as usual.
3. Open the `http://127.0.0.1:8765/…/` address it printed. The long part is the access token: don't share it. The files you served appear under **Files on the server** in the Data panel.
4. When you are done: `scancel JOBID` (it also ends at its time limit), and Ctrl+C the ssh command.

The server listens only on 127.0.0.1 of the compute node, so the tunnel has to end on that node (`ssh -J`). That needs Bouchet to accept SSH into a node while your job runs there, which many Slurm clusters allow but which has not been confirmed for Bouchet. If the command is refused, use `serve.sh --node-port`. The server then listens on the node's cluster address, and the tunnel goes through the login node. Other cluster users could reach that port, but without the token they get nothing. `serve.sh --login` serves from the login node for quick looks at small files.

On any machine, `firstlook serve PATHS` does the same by hand. It prints the address, and `ssh -N -L PORT:127.0.0.1:PORT HOST` makes it reachable from elsewhere. `--bind ADDRESS` listens on another address (it warns that the token is then the only protection), `--port` picks the port, and `--info-file` writes the address to a file only you can read.
