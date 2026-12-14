//! Raise the open-file limit at startup.
//!
//! A dataset of many files holds a few descriptors per file (netCDF-C's
//! HDF5 handle and the positioned-read handle), so the default soft limits
//! (256 on macOS, 1024 on Linux) end a folder of a few hundred files with
//! "Too many open files". The hard limit is usually much higher, and a
//! process may raise its soft limit up to it.

/// Raise the soft `RLIMIT_NOFILE` to the hard limit (on macOS to at most
/// `OPEN_MAX`, 10240, which the kernel requires). Returns the new soft
/// limit, or `None` when it could not be read or changed. Safe to call more
/// than once.
#[cfg(unix)]
pub fn raise_fd_limit() -> Option<u64> {
    // SAFETY: getrlimit/setrlimit with a valid out-pointer.
    unsafe {
        let mut lim: libc::rlimit = std::mem::zeroed();
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut lim) != 0 {
            return None;
        }
        // setrlimit rejects RLIM_INFINITY for open files: on macOS more
        // than OPEN_MAX (10240), on Linux more than fs.nr_open (1048576 by
        // default).
        let cap = if cfg!(target_os = "macos") {
            10240
        } else {
            1 << 20
        };
        let want = lim.rlim_max.min(cap);
        if want <= lim.rlim_cur {
            return Some(lim.rlim_cur as u64);
        }
        let old = lim.rlim_cur;
        lim.rlim_cur = want;
        if libc::setrlimit(libc::RLIMIT_NOFILE, &lim) != 0 {
            log::debug!("could not raise the open-file limit from {old} to {want}");
            return Some(old as u64);
        }
        log::debug!("open-file limit raised from {old} to {want}");
        Some(want as u64)
    }
}

/// Not needed (or available) on this platform.
#[cfg(not(unix))]
pub fn raise_fd_limit() -> Option<u64> {
    None
}

#[cfg(all(test, unix))]
mod tests {
    #[test]
    fn raises_to_hard_limit() {
        let n = super::raise_fd_limit().expect("limit");
        // SAFETY: as above.
        let mut lim: libc::rlimit = unsafe { std::mem::zeroed() };
        assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut lim) }, 0);
        assert_eq!(lim.rlim_cur as u64, n);
        assert!(n >= 256);
        // Idempotent.
        assert_eq!(super::raise_fd_limit(), Some(n));
    }
}
