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

/// Mark every open descriptor above stderr close-on-exec.
///
/// netCDF-C and HDF5 open files without `O_CLOEXEC`, so a program this
/// process starts (`ssh` for a remote session, a test's helper) inherits
/// them, and with them HDF5's lock on the file, for as long as it runs:
/// adding a variable to that file then fails ("another program may have it
/// open"). Called after opening a file and before starting a program.
/// Nothing here hands descriptors to children on purpose (Rust's own are
/// close-on-exec already).
#[cfg(unix)]
pub fn close_on_exec_all() {
    let dir = if cfg!(target_os = "linux") {
        "/proc/self/fd"
    } else {
        "/dev/fd"
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let fds: Vec<i32> = entries
        .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
        .filter(|&fd| fd > 2)
        .collect();
    for fd in fds {
        // SAFETY: fcntl on a descriptor number; a closed one (the listing's
        // own) just fails.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags >= 0 && flags & libc::FD_CLOEXEC == 0 {
                libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
        }
    }
}

/// Windows handles are not inherited unless marked so.
#[cfg(not(unix))]
pub fn close_on_exec_all() {}

/// Held shared while C libraries open files (until their descriptors are
/// marked), and exclusively while starting a program, so no program starts
/// in between and inherits one.
static SPAWN: parking_lot::RwLock<()> = parking_lot::RwLock::new(());

/// Run `f`, which opens files through C libraries, then mark every
/// descriptor close-on-exec; programs started meanwhile wait.
pub fn opening<T>(f: impl FnOnce() -> T) -> T {
    let _g = SPAWN.read_recursive();
    let r = f();
    close_on_exec_all();
    r
}

/// Start a program with `f`, after marking every descriptor close-on-exec
/// and while no file is half-opened.
pub fn spawning<T>(f: impl FnOnce() -> T) -> T {
    let _g = SPAWN.write();
    close_on_exec_all();
    f()
}

#[cfg(all(test, unix))]
mod tests {
    #[test]
    fn descriptors_become_close_on_exec() {
        // SAFETY: a plain open/fcntl/close of /dev/null.
        unsafe {
            let fd = libc::open(c"/dev/null".as_ptr(), libc::O_RDONLY);
            assert!(fd > 2);
            assert_eq!(libc::fcntl(fd, libc::F_GETFD) & libc::FD_CLOEXEC, 0);
            super::close_on_exec_all();
            assert_ne!(libc::fcntl(fd, libc::F_GETFD) & libc::FD_CLOEXEC, 0);
            libc::close(fd);
        }
    }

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
