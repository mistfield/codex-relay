//! Small Unix primitives shared by the CLI, selection loop and terminal screens.
use anyhow::{Result, bail, ensure};
use std::{
    env,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Read, Write},
    os::fd::AsRawFd,
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        process::ExitStatusExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::atomic::{AtomicI32, Ordering},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

static STOP: AtomicI32 = AtomicI32::new(0);
extern "C" fn received(sig: i32) {
    STOP.store(sig, Ordering::Relaxed);
}
pub fn listen() {
    // No allocation or terminal writes from signal context. A normal unwind releases guards.
    unsafe {
        for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT] {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = received as *const () as libc::sighandler_t;
            libc::sigemptyset(&mut sa.sa_mask);
            libc::sigaction(sig, &sa, std::ptr::null_mut());
        }
    }
}
pub fn signal() -> i32 {
    STOP.load(Ordering::Relaxed)
}
pub fn check() -> Result<()> {
    ensure!(signal() == 0, "Interrupted");
    Ok(())
}
pub fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}
pub fn env_secs(name: &str, default: f64) -> Duration {
    let secs = env::var(name)
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|n| n.is_finite())
        .unwrap_or(default);
    Duration::from_secs_f64(secs.clamp(0., 86400.))
}
pub fn pause(duration: Duration) -> Result<()> {
    let end = Instant::now() + duration;
    while Instant::now() < end {
        check()?;
        thread::sleep(
            end.saturating_duration_since(Instant::now())
                .min(Duration::from_millis(50)),
        );
    }
    check()
}
pub fn code(status: ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(1))
}
pub fn pid_alive(pid: i32) -> bool {
    pid > 0
        && (unsafe { libc::kill(pid, 0) } == 0
            || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM))
}
pub fn home() -> PathBuf {
    env::home_dir().expect("A home directory is required")
}
pub fn resolve(path: &Path, base: &Path) -> PathBuf {
    let full = match path.strip_prefix("~") {
        Ok(p) => home().join(p),
        Err(_) => base.join(path),
    };
    if let Ok(p) = full.canonicalize() {
        return p;
    }
    let mut out = PathBuf::new();
    for part in full.components() {
        match part {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}
pub fn private_dir(dir: &Path) -> Result<()> {
    DirBuilder::new().mode(0o700).recursive(true).create(dir)?;
    let info = dir.symlink_metadata()?;
    ensure!(
        info.is_dir() && info.uid() == unsafe { libc::getuid() },
        "Expected a private directory at {}",
        dir.display()
    );
    if info.mode() & 0o077 != 0 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}
pub fn stage_private(path: &Path, data: impl AsRef<[u8]>) -> Result<tempfile::NamedTempFile> {
    let parent = path.parent().expect("private file has a directory");
    private_dir(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(data.as_ref())?;
    file.flush()?;
    Ok(file)
}
pub fn write_private(path: &Path, data: impl AsRef<[u8]>) -> Result<()> {
    stage_private(path, data)?.persist(path)?;
    Ok(())
}
pub fn read_small(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let m = file.metadata()?;
    if !m.is_file() || m.len() > limit {
        return Err(io::Error::other("Invalid local file"));
    }
    let mut bytes = Vec::with_capacity(m.len() as usize);
    file.take(limit).read_to_end(&mut bytes)?;
    Ok(bytes)
}
pub fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}
/// The file descriptor owns the flock, including during a panic or an early return.
pub fn mutex(dir: &Path, name: &str) -> Result<File> {
    private_dir(dir)?;
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dir.join(name))?;
    ensure!(file.metadata()?.is_file(), "Invalid lock file");
    loop {
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
            return Ok(file);
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e.into());
        }
        check()?;
    }
}
pub fn ready(fd: i32, timeout: Duration) -> io::Result<bool> {
    let mut pfd = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    let rc = unsafe {
        libc::poll(
            &mut pfd,
            1,
            timeout.as_millis().min(i32::MAX as u128) as i32,
        )
    };
    if rc < 0 {
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
    Ok(rc > 0)
}
pub fn terminate(child: &mut Child, grace: Duration) {
    if child.try_wait().ok().flatten().is_some() {
        return;
    }
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let end = Instant::now() + grace;
    while Instant::now() < end {
        if child.try_wait().ok().flatten().is_some() {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
}
/// Always reap short-lived helper processes, even when a screen is cancelled.
pub struct Helper(pub Child);
impl Drop for Helper {
    fn drop(&mut self) {
        terminate(&mut self.0, Duration::from_millis(180));
    }
}

pub fn capture(cmd: &mut Command, timeout: Duration) -> Result<(i32, String)> {
    let mut child = Helper(
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let mut out = child.0.stdout.take().unwrap();
    let mut bytes = Vec::new();
    let mut buf = [0u8; 32768];
    let deadline = Instant::now() + timeout;
    loop {
        if Instant::now() >= deadline {
            bail!("Process timed out")
        }
        if ready(out.as_raw_fd(), Duration::from_millis(50))? {
            let n = out.read(&mut buf)?;
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&buf[..n]);
            ensure!(
                bytes.len() <= 32 * 1024 * 1024,
                "Process output is too large"
            );
        }
    }
    loop {
        if let Some(exit) = child.0.try_wait()? {
            return Ok((code(exit), String::from_utf8_lossy(&bytes).into_owned()));
        }
        if Instant::now() >= deadline {
            bail!("Process timed out")
        }
        thread::sleep(Duration::from_millis(5));
    }
}
