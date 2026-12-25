//! Arm one fixed restore at startup. Only the unprivileged lid watcher owns
//! the lock. The OS releases it on watcher exit, even across terminal tabs.
use crate::runtime;
use std::{
    fs::File,
    io,
    os::fd::AsRawFd,
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const PENDING: &str = ".nosleep-restore.pid";
const LOCKF: &[&str] = &["/usr/bin/lockf", "-k", "-s", "/dev/fd/0"];

pub(super) fn gate(dir: &Path) -> io::Result<(File, File)> {
    let file = tempfile::NamedTempFile::new_in(dir)?;
    // Separate open descriptions are essential. A dup would own the same lock.
    let waiter = file.reopen()?;
    let owner = file.into_file(); // unlink before passing either descriptor
    // SAFETY: owner stays open until moved to the watcher's stdin.
    if unsafe { libc::flock(owner.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((owner, waiter))
}

pub(super) fn arm(dir: &Path, watcher: u32, waiter: File) {
    let pending = dir.join(PENDING);
    if super::simulated() || runtime::write_private(&pending, watcher.to_string()).is_err() {
        return;
    }
    // No shell, password input, timestamp renewal or user-supplied arguments.
    // sudo checks the current ticket now. lockf can only run this one pmset.
    let ok = Command::new("/usr/bin/sudo")
        .args(["-N", "-n", "-b", "--"])
        .args(LOCKF)
        .args(["/usr/bin/pmset", "-a", "disablesleep", "0"])
        .current_dir("/")
        .stdin(waiter)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        let _ = runtime::remove(&pending);
    }
}

pub(super) fn release(dir: &Path) -> anyhow::Result<bool> {
    let pending = dir.join(PENDING);
    if super::simulated() || !pending.exists() {
        return Ok(false);
    }
    let watcher = super::pid(&pending);
    if watcher.is_none() || watcher != super::pid(&dir.join(super::LID)) {
        let _ = runtime::remove(&pending);
        return Ok(false);
    }
    super::stop_daemon(dir, super::LID)?;
    let _ = runtime::remove(&pending);
    Ok(wait_for_restore())
}

fn wait_for_restore() -> bool {
    // Check actual power state, not just the exit status of sudo -b.
    let end = Instant::now() + Duration::from_secs(2);
    while Instant::now() < end {
        if super::state() == Some(false) {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    false
}

// A forced quit may bypass every Session destructor. The watcher is the only
// remaining owner of the lock in that case. Never wait on a closing client
// that is itself waiting for this process, or release a manual assertion.
#[cfg(target_os = "macos")]
pub(super) fn recover(dir: &Path) -> bool {
    let pending = dir.join(PENDING);
    let me = Some(std::process::id() as i32);
    if super::pid(&pending) != me || !super::ready_to_restore(dir) {
        return false;
    }
    let Ok(lock) = File::open(dir.join(".power.lock")) else {
        return false;
    };
    if lock.try_lock().is_err()
        || super::pid(&dir.join(super::LID)) != me
        || super::pid(&pending) != me
        || !super::ready_to_restore(dir)
    {
        return false;
    }
    // SAFETY: the registered watcher holds the anonymous file on stdin.
    if unsafe { libc::flock(libc::STDIN_FILENO, libc::LOCK_UN) } < 0 {
        return false;
    }
    let _ = runtime::remove(&pending);
    if !wait_for_restore() {
        return false;
    }
    super::watch::restore(dir);
    let _ = runtime::remove(&dir.join(super::AUTO));
    let _ = runtime::remove(&dir.join(super::LID));
    true
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_owner_releases_the_one_shot_command() {
        let dir = tempfile::tempdir().unwrap();
        let (owner, waiter) = gate(dir.path()).unwrap();
        let second = owner.try_clone().unwrap();
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
        let mut job = Command::new(LOCKF[0])
            .args(&LOCKF[1..])
            .args(["/bin/echo", "restored"])
            .stdin(waiter)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        drop(owner);
        thread::sleep(Duration::from_millis(100));
        assert!(job.try_wait().unwrap().is_none());
        drop(second);
        let out = job.wait_with_output().unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"restored\n");
    }
}
