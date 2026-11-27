#!/bin/bash
# A Slurm job that FirstLook can attach to for sessions longer than the devel
# partition allows (6 hours). Submit it on the Bouchet login node:
#
#     sbatch agent-job.sh
#
# then, in FirstLook: Remote → Connect…, "Attach to a job", and enter the job
# id that sbatch printed (or find it with `squeue --me`). The agent runs as an
# extra step inside this job (srun --jobid=N --overlap, which is how YCRC
# documents attaching to a running job), on its compute node and within its
# limits. Cancel the job with `scancel <jobid>` when you are done.
#
# Partition limits come from YCRC's Bouchet page
# (https://docs.ycrc.yale.edu/clusters/bouchet/): `day` is the default
# partition, with a 1-day maximum; `week` allows 7 days. Check that page for
# current limits before changing the values below.
#
#SBATCH --job-name=firstlook-host
#SBATCH --partition=day
#SBATCH --time=12:00:00
#SBATCH --nodes=1
#SBATCH --ntasks=1
#SBATCH --cpus-per-task=4
#SBATCH --mem=16G
#SBATCH --output=firstlook-host-%j.out
#
# FILL IN if your group bills jobs to a specific account (ask your PI or
# YCRC); remove the extra '#' to enable the line:
##SBATCH --account=YOUR_ACCOUNT

echo "FirstLook host job ${SLURM_JOB_ID} on $(hostname), started $(date)."
echo "In FirstLook choose \"Attach to a job\" and enter: ${SLURM_JOB_ID}"
# Hold the allocation; FirstLook's agent steps share it.
exec sleep infinity
