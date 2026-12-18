//! Moving a running Codex home leaves the server writing to its previous path.
//! Stop the managed daemon while its control files are still in place.
use super::Profile;
use crate::{App, runtime};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{
    io,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Updater {
    pid: i32,
    process_start_time: String,
}

impl Updater {
    // A stale pid file alone never authorizes signalling a process. Check the
    // owner, detached terminal, start time, profile-specific binary and exact
    // updater command. Also verify the executable actually mapped by the OS.
    fn matches(&self, profile: &Profile) -> Result<bool> {
        if self.pid <= 1 || self.process_start_time.is_empty() || !runtime::pid_alive(self.pid) {
            return Ok(false);
        }
        let pid = self.pid.to_string();
        let (status, line) = runtime::capture(
            Command::new("/bin/ps").env("LC_ALL", "C").args([
                "-ww",
                "-p",
                &pid,
                "-o",
                "uid=,tty=,lstart=,command=",
            ]),
            Duration::from_secs(2),
        )?;
        if status != 0 {
            return Ok(false);
        }
        let Some(exe) = self.executable(&line, &profile.dir) else {
            return Ok(false);
        };
        let (status, files) = runtime::capture(
            Command::new("/usr/sbin/lsof").args(["-nP", "-a", "-p", &pid, "-d", "txt", "-Fn"]),
            Duration::from_secs(2),
        )?;
        Ok(status == 0 && files.lines().any(|s| s.strip_prefix('n') == Some(exe)))
    }

    fn executable<'a>(&self, line: &'a str, dir: &Path) -> Option<&'a str> {
        let (owner, rest) = line.trim().split_once(char::is_whitespace)?;
        if owner.parse::<u32>().ok()? != unsafe { libc::getuid() } {
            return None;
        }
        let exe = rest
            .trim_start()
            .strip_prefix("??")?
            .trim_start()
            .strip_prefix(&self.process_start_time)?
            .trim_start()
            .strip_suffix(" app-server daemon pid-update-loop")?;
        let releases = dir.join("packages/app-server-daemon/releases");
        let version = Path::new(exe.strip_suffix("/bin/codex")?)
            .strip_prefix(releases)
            .ok()?;
        (version.file_name().is_some() && version.components().count() == 1).then_some(exe)
    }
}

pub(super) fn stop(app: &App, p: &Profile) -> Result<()> {
    let dir = p.dir.join("app-server-daemon");
    let m = match dir.symlink_metadata() {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    ensure!(m.is_dir(), "Unexpected app-server directory. Profile kept.");
    let mut cmd = Command::new(&app.binary);
    p.configure(&mut cmd);
    let (code, _) = runtime::capture(
        cmd.args(["app-server", "daemon", "stop"]),
        Duration::from_secs(20),
    )
    .context("Could not stop the Codex daemon. Profile kept.")?;
    ensure!(
        code == 0,
        "Could not stop the Codex daemon for account {}. Profile kept.",
        p.name
    );

    // Codex's stop command can leave its independent pid-update-loop running.
    let Some(updater) = runtime::read_small(&dir.join("daemon-updater.pid"), 4096)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Updater>(&bytes).ok())
    else {
        return Ok(());
    };
    if updater.matches(p)? {
        runtime::check()?;
        let rc = unsafe { libc::kill(updater.pid, libc::SIGTERM) };
        ensure!(
            rc == 0 || !runtime::pid_alive(updater.pid),
            "Could not stop the Codex updater. Profile kept."
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while runtime::pid_alive(updater.pid) {
            ensure!(
                Instant::now() < deadline,
                "Codex updater is still running. Profile kept."
            );
            runtime::pause(Duration::from_millis(50))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_detached_profile_updater_matches() {
        let started = "Fri Dec 18 21:52:43 2026";
        let record = Updater {
            pid: 42,
            process_start_time: started.into(),
        };
        let home = Path::new("/tmp/profile with spaces");
        let exe = format!(
            "{}/packages/app-server-daemon/releases/0.179.0/bin/codex",
            home.display()
        );
        let uid = unsafe { libc::getuid() };
        let valid = format!("  {uid} ??   {started}    {exe} app-server daemon pid-update-loop\n");
        assert_eq!(record.executable(&valid, home), Some(exe.as_str()));
        for other in [
            valid.replace("??", "ttys002"),
            valid.replacen(&uid.to_string(), &uid.wrapping_add(1).to_string(), 1),
            valid.replace("21:52:43", "21:52:44"),
            valid.replace("profile with spaces", "other"),
            valid.replace("pid-update-loop", "pid-update-loop another-argument"),
            valid.replace("0.179.0", "../other"),
            valid.replace("daemon pid-update-loop", "--stdio"),
        ] {
            assert!(record.executable(&other, home).is_none());
        }
    }
}
