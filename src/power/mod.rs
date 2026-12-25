//! Sleep protection is opt-in. Manual, automatic and externally enabled
//! settings have distinct ownership, including during upgrades.
mod deferred;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
mod watch;

use crate::{
    activity,
    runtime::{self, Helper},
    ui::{self, status::Status},
};
use anyhow::{Context, Result, ensure};
use std::{
    env,
    io::{self, IsTerminal, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{self, Command, Stdio},
    thread,
    time::Duration,
};

const AUTO: &str = ".disablesleep-managed";
const MANUAL: &str = ".disablesleep-manual";
const LID: &str = ".nosleep-lidwatch.pid";
const CAFF: &str = ".nosleep-caffeinate.pid";

fn simulated() -> bool {
    env::var_os("CODEX_NOSLEEP_FAKE_STATE").is_some()
}
fn flag(key: &str) -> Option<bool> {
    let value = env::var(key).ok()?;
    let text = if Path::new(&value).is_absolute() {
        String::from_utf8(runtime::read_small(Path::new(&value), 80).ok()?).ok()?
    } else {
        value
    };
    Some(matches!(
        text.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes"
    ))
}
fn state() -> Option<bool> {
    if simulated() {
        return flag("CODEX_NOSLEEP_FAKE_STATE");
    }
    #[cfg(target_os = "macos")]
    if let Some(value) = mac::property(c"SleepDisabled") {
        return Some(value);
    }
    let (code, text) = runtime::capture(
        Command::new("/usr/sbin/ioreg").args(["-n", "IOPMrootDomain", "-r", "-d", "1"]),
        Duration::from_secs(3),
    )
    .ok()?;
    if code != 0 {
        return None;
    }
    if text.contains("\"SleepDisabled\" = Yes") {
        Some(true)
    } else if text.contains("\"SleepDisabled\" = No") {
        Some(false)
    } else {
        None
    }
}
pub fn active() -> bool {
    state().unwrap_or(false)
}

fn quiet(cmd: &mut Command) -> &mut Command {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
}

fn toggle(on: bool, interactive: bool) -> bool {
    let arg = if on { "1" } else { "0" };
    // Offline tests must never run sudo, even if the fake state is missing.
    let mut cmd = if simulated() {
        let Some(fake) = env::var_os("CODEX_NOSLEEP_PMSET_MOCK") else {
            return false;
        };
        let mut cmd = Command::new(fake);
        cmd.arg(arg);
        if !interactive {
            cmd.arg("--non-interactive");
        }
        cmd
    } else {
        let mut cmd = Command::new("/usr/bin/sudo");
        if !interactive {
            cmd.arg("-n");
        } else {
            let prompt = if on {
                "Mac password to stay awake with the lid closed: "
            } else {
                "Mac password to restore sleep: "
            };
            cmd.args(["-p", prompt]);
        }
        cmd.args(["/usr/bin/pmset", "-a", "disablesleep", arg]);
        cmd
    };
    if !interactive {
        quiet(&mut cmd);
    }
    cmd.status().is_ok_and(|s| s.success()) && state() == Some(on)
}
fn set(on: bool, can_prompt: bool, mut hud: Option<&mut Status>) -> bool {
    if toggle(on, false) {
        return true;
    }
    if !can_prompt || runtime::signal() != 0 {
        return false;
    }
    if let Some(status) = hud.as_mut() {
        status.close();
    }
    toggle(on, true)
}

fn pid(path: &Path) -> Option<i32> {
    let value = String::from_utf8(runtime::read_small(path, 40).ok()?).ok()?;
    let pid = value.trim().parse::<i32>().ok()?;
    (pid > 1 && runtime::pid_alive(pid)).then_some(pid)
}
fn daemon(locks: &Path, marker: &str) -> Option<i32> {
    if simulated() {
        return None;
    }
    let pid = pid(&locks.join(marker))?;
    // A stale PID file alone does not identify a process. Match the owner
    // and invocation, including an already-running legacy lid watcher.
    let (exit, output) = runtime::capture(
        Command::new("/bin/ps").args(["-ww", "-p", &pid.to_string(), "-o", "uid=,args="]),
        Duration::from_secs(2),
    )
    .ok()?;
    let parts: Vec<_> = output.split_whitespace().collect();
    if exit != 0 || parts.first()?.parse::<u32>().ok()? != unsafe { libc::getuid() } {
        return None;
    }
    let known = match marker {
        CAFF => parts.get(1..) == Some(&["/usr/bin/caffeinate", "-i"][..]),
        LID => {
            parts.last() == Some(&"_watch-lid")
                && parts
                    .iter()
                    .any(|arg| arg.ends_with("/codex-nosleep") || arg.ends_with("/codex-relay"))
        }
        _ => false,
    };
    known.then_some(pid)
}

fn ensure_daemon(locks: &Path, marker: &str, preauthorize: bool) -> Result<()> {
    if simulated() || daemon(locks, marker).is_some() {
        return Ok(());
    }
    let mut cmd = if marker == CAFF {
        let mut c = Command::new("/usr/bin/caffeinate");
        c.arg("-i");
        c
    } else {
        let mut c = Command::new(env::current_exe()?);
        c.args(["nosleep", "_watch-lid"])
            .env("CODEX_NOSLEEP_LOCKS_DIR", locks);
        c
    };
    // SAFETY: setsid and errno access are async-signal-safe after fork.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    quiet(&mut cmd);
    let waiter = if preauthorize && marker == LID {
        deferred::gate(locks).ok().map(|(owner, waiter)| {
            cmd.stdin(owner);
            waiter
        })
    } else {
        None
    };
    let mut child = cmd.spawn()?;
    if let Err(e) = runtime::write_private(&locks.join(marker), child.id().to_string()) {
        runtime::terminate(&mut child, Duration::from_millis(300));
        return Err(e);
    }
    if let Some(waiter) = waiter {
        deferred::arm(locks, child.id(), waiter);
    }
    Ok(())
}

fn stop_daemon(locks: &Path, marker: &str) -> Result<()> {
    if simulated() {
        return Ok(());
    }
    let file = locks.join(marker);
    if let Some(active) = daemon(locks, marker) {
        unsafe {
            libc::kill(active, libc::SIGTERM);
        }
        if marker == LID {
            for _ in 0..20 {
                if pid(&file) != Some(active) {
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
    runtime::remove(&file)?;
    Ok(())
}

fn legacy_client(entry: &activity::Entry) -> bool {
    entry.power.is_none() && entry.operation.is_empty() && !entry.account.is_empty()
}

fn mark(locks: &Path, marker: &str, previous: bool) -> Result<()> {
    let mut text = String::from(if marker == MANUAL {
        "manual\n"
    } else {
        "auto\n"
    });
    if marker == AUTO {
        // We just found sleep enabled and acquired protection under the
        // power lock. Already running 1.3.2 clients had finished startup
        // without it. Remember those PIDs for the last new tab to exit.
        for entry in activity::entries(locks, false) {
            if legacy_client(&entry) && entry.updated > 0. {
                text += &format!("passive={}\n", entry.pid);
            }
        }
    }
    if let Err(e) = runtime::write_private(&locks.join(marker), text) {
        if !previous && !toggle(false, false) {
            eprintln!("Sleep protection is still active. Run codex-relay nosleep off.");
        }
        return Err(e);
    }
    Ok(())
}

fn restore(locks: &Path, can_prompt: bool) -> Result<()> {
    let enabled = state().context("Cannot read SleepDisabled. Run codex-relay nosleep status.")?;
    let had_watcher = locks.join(LID).exists();
    let restored = deferred::release(locks)?;
    if enabled && !restored && !set(false, can_prompt, None) {
        if had_watcher {
            // Keep the existing display behavior if the fallback is cancelled.
            let _ = ensure_daemon(locks, LID, false);
        }
        anyhow::bail!("Sleep protection is still active. Run codex-relay nosleep off.")
    }
    stop_daemon(locks, LID)?;
    stop_daemon(locks, CAFF)?;
    #[cfg(target_os = "macos")]
    if !simulated() {
        watch::restore(locks);
    }
    runtime::remove(&locks.join(MANUAL))?;
    runtime::remove(&locks.join(AUTO))?;
    Ok(())
}
fn can_prompt() -> bool {
    (io::stdin().is_terminal() && io::stderr().is_terminal())
        || (simulated() && env::var_os("CODEX_NOSLEEP_PMSET_MOCK").is_some())
}
fn ready_to_restore(locks: &Path) -> bool {
    if locks.join(MANUAL).exists() || !locks.join(AUTO).exists() {
        return false;
    }
    let marker = runtime::read_small(&locks.join(AUTO), 16 * 1024).unwrap_or_default();
    let marker = String::from_utf8_lossy(&marker);
    !activity::entries(locks, false).iter().any(|e| {
        e.operation.is_empty()
            && e.power.unwrap_or_else(|| {
                !e.account.is_empty()
                    && !marker
                        .lines()
                        .any(|line| line == format!("passive={}", e.pid))
            })
    })
}
pub struct Session<'a> {
    locks: &'a Path,
    assertion: Option<Helper>,
    pub clean_exit: bool,
}
impl<'a> Session<'a> {
    pub fn join(locks: &'a Path, auto: bool) -> Option<Self> {
        // Older Relay waits for every active tab, even one that opted out.
        // In that mixed-version case take responsibility for cleanup only.
        if !auto
            && !(locks.join(AUTO).exists()
                && activity::entries(locks, false).iter().any(legacy_client))
        {
            return None;
        }
        Some(Self {
            locks,
            assertion: None,
            clean_exit: false,
        })
    }
    fn enable(&self, hud: &mut Status, preauthorize: bool) -> Result<()> {
        let _guard = runtime::mutex(self.locks, ".power.lock")?;
        let enabled = state().context("Cannot read the current sleep setting.")?;
        if !enabled {
            if !can_prompt() {
                return Ok(());
            }
            ensure!(set(true, true, Some(hud)), "Closed-lid mode is off.");
            if !self.locks.join(MANUAL).exists() {
                mark(self.locks, AUTO, false)?;
            }
        }
        let newly_managed = !enabled && !self.locks.join(MANUAL).exists();
        ensure_daemon(self.locks, LID, newly_managed && preauthorize)
    }
    pub fn start(&mut self, hud: &mut Status, preauthorize: bool) {
        if !simulated() {
            let mut cmd = Command::new("/usr/bin/caffeinate");
            cmd.args(["-i", "-w", &process::id().to_string()]);
            self.assertion = quiet(&mut cmd).spawn().ok().map(Helper);
        }
        if let Err(err) = self.enable(hud, preauthorize) {
            hud.close();
            eprintln!("Could not set sleep protection: {err:#}");
        }
    }
    fn finish(&self) -> Result<()> {
        let _guard = runtime::mutex(self.locks, ".power.lock")?;
        if !ready_to_restore(self.locks) {
            return Ok(());
        }
        restore(self.locks, can_prompt())?;
        if self.clean_exit {
            // Remove any sudo prompt only after successful restoration.
            ui::clear_viewport();
        }
        Ok(())
    }
}
impl Drop for Session<'_> {
    fn drop(&mut self) {
        drop(self.assertion.take());
        if let Err(err) = self.finish() {
            eprintln!("{}", ui::clean(&format!("{err:#}")));
        }
    }
}
fn report(locks: &Path) -> Result<()> {
    let sessions: Vec<_> = activity::entries(locks, false)
        .into_iter()
        .filter(|e| e.operation.is_empty())
        .collect();
    let mut names: Vec<_> = sessions
        .into_iter()
        .map(|e| {
            if !e.account.is_empty() {
                ui::clean(&e.account)
            } else if e.reserved.is_empty() {
                "waiting".into()
            } else {
                format!("waiting→{}", ui::clean(&e.reserved))
            }
        })
        .collect();
    names.sort_by(|a, b| crate::profiles::natural(a, b));
    let mode = if locks.join(MANUAL).exists() {
        "manual"
    } else if locks.join(AUTO).exists() {
        "automatic"
    } else {
        "external"
    };
    match state() {
        Some(true) => {
            if mode == "automatic" && names.is_empty() {
                writeln!(
                    io::stdout(),
                    "No active windows. Use codex-relay nosleep off to restore normal sleep."
                )?;
            }
            writeln!(
                io::stdout(),
                "☾  lid no-sleep: active ({mode}, SleepDisabled = Yes)"
            )?;
        }
        Some(false) => writeln!(io::stdout(), "◦  lid no-sleep: off (SleepDisabled = No)")?,
        None => anyhow::bail!("Cannot read SleepDisabled on this Mac."),
    }
    let count = names.len();
    let sessions = if names.is_empty() {
        "none".into()
    } else {
        names.join(", ")
    };
    let caffeinate = if daemon(locks, CAFF).is_some() {
        "on"
    } else {
        "off"
    };
    let watcher = if daemon(locks, LID).is_some() {
        "active"
    } else {
        "off"
    };
    writeln!(
        io::stdout(),
        "   active codex-relay tabs: {count} ({sessions}) · bg caffeinate: {caffeinate} · lid display auto-off: {watcher}"
    )?;
    Ok(())
}

pub fn help() -> Result<i32> {
    writeln!(
        io::stdout(),
        "Codex Relay sleep protection
  codex-relay nosleep status   Show sleep settings and open windows
  codex-relay nosleep on       Keep the Mac awake with the lid closed
  codex-relay nosleep off      Restore normal sleep

Running codex-relay nosleep alone shows the current status."
    )?;
    Ok(0)
}

pub fn manage(base: &Path, args: &[String]) -> Result<i32> {
    let locks = env::var_os("CODEX_NOSLEEP_LOCKS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| base.join(".relay-locks"));
    let action = args.first().map_or("status", String::as_str);
    if args.len() > 1 {
        invalid!("Usage: codex-relay nosleep [on | off | status]")
    }
    match action {
        "status" | "st" | "info" => report(&locks)?,
        "on" | "enable" | "start" => {
            let _guard = runtime::mutex(&locks, ".power.lock")?;
            let was = state().context("Cannot read the current sleep setting.")?;
            ensure!(
                was || set(true, can_prompt(), None),
                "Could not enable closed-lid mode."
            );
            mark(&locks, MANUAL, was)?;
            runtime::remove(&locks.join(AUTO))?;
            ensure_daemon(&locks, CAFF, false)?;
            ensure_daemon(&locks, LID, false)?;
            writeln!(
                io::stdout(),
                "☾  Manual sleep protection is active. Restore with codex-relay nosleep off."
            )?;
        }
        "off" | "disable" | "stop" => {
            let _guard = runtime::mutex(&locks, ".power.lock")?;
            restore(&locks, can_prompt())?;
            writeln!(io::stdout(), "☾  Normal sleep restored.")?;
        }
        "ensure-daemons" => {
            let _guard = runtime::mutex(&locks, ".power.lock")?;
            ensure!(
                active(),
                "SleepDisabled = No. Enable first with codex-relay nosleep on."
            );
            ensure_daemon(&locks, CAFF, false)?;
            ensure_daemon(&locks, LID, false)?;
            report(&locks)?;
        }
        #[cfg(target_os = "macos")]
        "_watch-lid" => {
            ensure!(!simulated(), "Display control is disabled in simulation.");
            watch::run(&locks)?;
        }
        "-h" | "--help" | "help" => return help(),
        _ => invalid!("Unknown command '{action}'. Use on, off or status."),
    }
    Ok(0)
}
