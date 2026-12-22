//! Local profiles and reversible operations. Authentication stays in the Codex CLI.
mod daemon;

use crate::{
    App,
    activity::{self, Lease},
    config, login, probe,
    runtime::{self, home, private_dir},
    ui,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    cmp::Ordering,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, Write},
    os::fd::AsRawFd,
    os::unix::fs::{self as unix, DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    #[serde(rename = "profile_dir")]
    pub dir: PathBuf,
    pub is_default: bool,
}
impl Profile {
    // A short-lived stdio probe may write caches even after its last reply.
    // Lock the home itself, so neither probes nor archive need to create it.
    pub fn lock_home(&self, exclusive: bool) -> Result<File> {
        let home = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
            .open(&self.dir)?;
        let mode = if exclusive {
            libc::LOCK_EX
        } else {
            libc::LOCK_SH | libc::LOCK_NB
        };
        while unsafe { libc::flock(home.as_raw_fd(), mode) } != 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error.into());
            }
            runtime::check()?;
        }
        let m = home.metadata()?;
        ensure!(
            (m.dev(), m.ino()) == identity(self)?,
            "The profile changed."
        );
        Ok(home)
    }

    pub fn exists(&self) -> bool {
        self.dir.symlink_metadata().is_ok_and(|m| m.is_dir())
    }
    pub fn configure(&self, cmd: &mut Command) {
        if self.is_default {
            cmd.env_remove("CODEX_HOME");
        } else {
            cmd.env("CODEX_HOME", &self.dir);
        }
    }
    pub fn link_config(&self, app: &App) -> Result<()> {
        if app.config.share_config && !self.is_default {
            let source = home().join(".codex/config.toml");
            let dest = self.dir.join("config.toml");
            if source.is_file()
                && !dest.is_symlink()
                && !dest.exists()
                && let Err(e) = unix::symlink(source, &dest)
                && (e.kind() != io::ErrorKind::AlreadyExists || !dest.is_file())
            {
                return Err(e.into());
            }
        }
        Ok(())
    }
}

// Compare digit runs by magnitude, so work2 sorts before work10.
pub fn natural(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.as_bytes(), b.as_bytes());
    while !x.is_empty() && !y.is_empty() {
        let cmp = if x[0].is_ascii_digit() && y[0].is_ascii_digit() {
            let count = |s: &[u8]| s.iter().take_while(|c| c.is_ascii_digit()).count();
            let (p, q) = (count(x), count(y));
            let c = p.cmp(&q).then_with(|| x[..p].cmp(&y[..q]));
            x = &x[p..];
            y = &y[q..];
            c
        } else {
            let c = x[0].to_ascii_lowercase().cmp(&y[0].to_ascii_lowercase());
            x = &x[1..];
            y = &y[1..];
            c
        };
        if !cmp.is_eq() {
            return cmp;
        }
    }
    x.len().cmp(&y.len()).then_with(|| a.cmp(b))
}
impl App {
    pub fn resolve(&self, word: &str) -> Result<Profile> {
        if matches!(word, "" | "1" | "default") {
            if self.config.exclude_default {
                invalid!(
                    "Account 1 is excluded from Relay. Choose another profile with codex acc ls."
                )
            }
            return Ok(Profile {
                name: "1".into(),
                dir: home().join(".codex"),
                is_default: true,
            });
        }
        if !config::name(word) || config::reserved(word) || self.config.projects.contains_key(word)
        {
            invalid!("Invalid or reserved account name: '{word}'.")
        }
        let folder = if config::digits(word) {
            if word.starts_with('0') {
                invalid!("Use an account number starting at 1, without leading zeros.")
            }
            let Ok(n) = word.parse::<u64>() else {
                invalid!("Invalid account number.")
            };
            (n - 1).to_string()
        } else {
            word.to_owned()
        };
        Ok(Profile {
            name: word.to_owned(),
            dir: self.base.join(folder),
            is_default: false,
        })
    }
    pub fn catalog(&self) -> Result<Vec<Profile>> {
        let mut list = Vec::new();
        if !self.config.exclude_default {
            let first = self.resolve("1")?;
            if !first.dir.is_symlink() {
                list.push(first);
            }
        }
        let files = match fs::read_dir(&self.base) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(list),
            other => other?,
        };
        for entry in files.flatten() {
            if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let Ok(id) = entry.file_name().into_string() else {
                continue;
            };
            if !config::name(&id) {
                continue;
            }
            let name = if config::digits(&id) {
                if id.starts_with('0') {
                    continue;
                }
                let Some(number) = id.parse::<u64>().ok().and_then(|n| n.checked_add(1)) else {
                    continue;
                };
                number.to_string()
            } else {
                id
            };
            if !config::reserved(&name) && !self.config.projects.contains_key(&name) {
                list.push(Profile {
                    name,
                    dir: entry.path(),
                    is_default: false,
                });
            }
        }
        list.sort_by(|a, b| natural(&a.name, &b.name));
        Ok(list)
    }
}

const HELP: &str = "Codex Relay
  codex                    Start in the current folder
  codex --title \"Name\"     Start a new named chat
  codex resume             Browse this project's conversations
  codex resume <ID>        Open a specific conversation
  codex resume \"Name\"      Open the latest chat in a named chain
  codex 2                  Start with account 2
  codex <project>          Start in a configured project folder
  codex --demo             Preview a switch offline
  codex --demo start       Preview account selection offline
  codex --demo queue       Include the wait for an available account
  codex --relay-version    Show the installed Relay version

A ready account is selected automatically. If none is ready, press y to wait
or Enter to exit. Project shortcuts live in ~/.config/codex-relay/config.json.

Accounts
  codex acc ls             Show limits and open windows
  codex acc bind           Reserve an account for exec in this folder
  codex acc unbind         Release this folder's idle reservation
  codex acc bindings       List reserved folders and accounts as JSON
  codex acc add <name>     Create a profile and sign in via Chrome Incognito
  codex acc login <name>   Sign in to an existing profile
  codex acc rm <name>      Archive an idle profile and its history

Mac
  codex nosleep            Keep this Mac awake until switched off
  codex nosleep off        Restore normal sleep
  codex nosleep status     Show sleep settings and open windows";

fn archive(p: &Profile, base: &Path, tag: &str) -> Result<PathBuf> {
    let dir = base.join(".archive");
    private_dir(&dir)?;
    let prefix = format!("{tag}-{}-", chrono::Local::now().format("%Y%m%d-%H%M%S"));
    let bucket = tempfile::Builder::new().prefix(&prefix).tempdir_in(dir)?;
    let dest = bucket.path().join(p.dir.file_name().unwrap());
    fs::rename(&p.dir, &dest)?;
    let _ = bucket.keep();
    Ok(dest)
}
fn identity(p: &Profile) -> Result<(u64, u64)> {
    let m = p.dir.symlink_metadata()?;
    ensure!(m.is_dir(), "Profile changed. Try again.");
    Ok((m.dev(), m.ino()))
}

fn confirm_archive(name: &str) -> Result<bool> {
    write!(
        io::stdout(),
        "Archive profile {name} and its local history? [y/N] "
    )?;
    io::stdout().flush()?;
    // read_line retries interrupted reads. Keep canonical input and check for
    // cancellation even when a pipe is open with only a partial answer.
    let mut input = io::stdin().lock();
    let mut answer = Vec::new();
    loop {
        runtime::check()?;
        if !runtime::ready(input.as_raw_fd(), Duration::from_millis(100))? {
            continue;
        }
        let chunk = input.fill_buf()?;
        let end = chunk.iter().position(|&c| c == b'\n');
        let n = end.unwrap_or(chunk.len());
        if answer.len() + n > 128 {
            return Ok(false);
        }
        answer.extend_from_slice(&chunk[..n]);
        if end.is_some() || chunk.is_empty() {
            break;
        }
        input.consume(n);
    }
    runtime::check()?;
    let answer = std::str::from_utf8(&answer)?.trim();
    Ok(answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes"))
}

pub fn manage(app: &mut App, args: &[String]) -> Result<i32> {
    let action = args.first().map_or("help", String::as_str);
    if matches!(action, "help" | "-h" | "--help") {
        writeln!(io::stdout(), "{HELP}")?;
        return Ok(0);
    }
    let mut rest = &args[1..];
    if matches!(action, "bind" | "unbind" | "bindings") {
        return crate::bindings::manage(app, action, rest);
    }
    if action == "ls" {
        if matches!(rest.first().map(String::as_str), Some("--accounts-dir")) && rest.len() >= 2 {
            app.base = runtime::resolve(Path::new(&rest[1]), &std::env::current_dir()?);
            app.locks = app.base.join(".relay-locks");
            rest = &rest[2..];
        }
        if rest.len() == 1 && matches!(&*rest[0], "-h" | "--help") {
            writeln!(
                io::stdout(),
                "usage: codex acc ls [-h]\n\nBrowse limits and open sessions.\nTab switches views. Enter opens details. Press w for reset dates, r to refresh and q to quit."
            )?;
            return Ok(0);
        }
        if !rest.is_empty() {
            invalid!("usage: codex acc ls [-h]")
        }
        return ui::accounts::show(app);
    }
    if !matches!(action, "add" | "rm" | "login") {
        invalid!("Unknown account command '{action}'. Run codex acc help.")
    }
    if rest.iter().any(|s| matches!(s.as_str(), "-h" | "--help"))
        || rest.get(1).is_some_and(|s| s == "help")
    {
        let usage = match action {
            "add" => {
                "add <name> [--device-auth | --with-api-key | --with-access-token]\nSign in via Chrome Incognito unless another method is specified."
            }
            "login" => {
                "login <name> [login options | status]\nSign in again or check the existing sign-in."
            }
            _ => {
                "rm [-f | --force] <name>\nArchive an idle profile. Use --force to skip confirmation."
            }
        };
        writeln!(io::stdout(), "usage: codex acc {usage}")?;
        return Ok(0);
    }
    let force =
        action == "rm" && matches!(rest.first().map(String::as_str), Some("-f" | "--force"));
    if force {
        rest = &rest[1..];
    }
    if rest.is_empty() || action == "rm" && rest.len() != 1 {
        invalid!("Usage: codex acc {action} <name>")
    }
    let options = &rest[1..];
    if action == "add"
        && !options.is_empty()
        && !options.iter().any(|s| {
            matches!(
                s.as_str(),
                "--device-auth" | "--with-api-key" | "--with-access-token"
            )
        })
    {
        invalid!("Choose a sign-in method. Run codex acc add --help.")
    }
    let p = app.resolve(&rest[0])?;
    let name = &p.name;
    if p.is_default && action != "login" {
        invalid!("Account 1 is the default profile. Use codex acc login 1 to sign in.")
    }
    // On a case-insensitive volume, a different spelling can open the same
    // directory while missing its reservation in the name-keyed busy map.
    if action != "add"
        && !p.is_default
        && p.exists()
        && !app.catalog()?.iter().any(|entry| entry.name == *name)
    {
        invalid!("Check the spelling of account '{name}'. Run codex acc ls.")
    }
    if action == "login" && options == ["status"] {
        if !p.exists() {
            invalid!("Account '{name}' not found.")
        }
        let _home = p.lock_home(false)?;
        let mut cmd = Command::new(&app.binary);
        p.configure(&mut cmd);
        return Ok(runtime::code(cmd.args(["login", "status"]).status()?));
    }
    let external = || activity::outside(app, std::slice::from_ref(&p), true);
    let check = |active: &activity::Busy| -> Result<()> {
        if p.dir.is_symlink() {
            invalid!("This profile is a link. No changes were made.")
        }
        if action == "add" && p.dir.exists() {
            invalid!("Account '{name}' already exists. Use codex acc login {name}.")
        }
        if action != "add" && !p.exists() {
            invalid!("Account '{name}' not found.")
        }
        let locks = activity::entries(&app.locks, false);
        let (mut busy, _) = activity::occupancy(app, std::slice::from_ref(&p), &locks, active);
        crate::bindings::protect(app, &mut busy, None)?;
        if busy.contains_key(name) {
            invalid!("Account {name} is busy. Close its window first.")
        }
        Ok(())
    };
    let mut original = None;
    if action == "rm" && !force {
        check(&external()?)?;
        original = Some(identity(&p)?);
        if !confirm_archive(name)? {
            writeln!(io::stdout(), "Cancelled.")?;
            return Ok(0);
        }
    }
    let active = external()?;
    let lease = Lease::new(&app.locks, false);
    {
        let _lock = runtime::mutex(&app.locks, ".select.lock")?;
        runtime::check()?;
        check(&active)?;
        if action == "rm" {
            let before = identity(&p)?;
            if original.is_some_and(|old| old != before) {
                invalid!("The profile changed during confirmation. Try again.")
            }
            let _home = p.lock_home(true)?;
            runtime::check()?;
            daemon::stop(app, &p)?;
            runtime::check()?;
            if before != identity(&p)? {
                invalid!("The profile changed while stopping Codex. Try again.")
            }
            check(&external()?)?;
            probe::invalidate(app)?;
            let dest = archive(&p, &app.base, name)?;
            writeln!(
                io::stdout(),
                "Archived profile {name} at {}",
                dest.display()
            )?;
            return Ok(0);
        }
        lease.publish(json!({"account":name,"profile_dir":p.dir,"cwd":"","operation":action}))?;
    }
    let mut created = None;
    let mut signed_in = false;
    let result = (|| -> Result<i32> {
        probe::invalidate(app)?;
        if action == "add" {
            fs::DirBuilder::new().mode(0o700).create(&p.dir)?;
            created = Some(identity(&p)?);
        }
        p.link_config(app)?;
        let mut cmd = Command::new(&app.binary);
        p.configure(&mut cmd);
        if action == "add" && options.is_empty() {
            login::incognito(&mut cmd, name)?;
        } else {
            let rc = runtime::code(
                cmd.arg("login")
                    .args(options)
                    .status()
                    .context("Could not launch Codex login")?,
            );
            if rc != 0 {
                eprintln!("Sign-in failed for account {name}.");
                return Ok(rc);
            }
        }
        signed_in = true;
        if action == "login" {
            let mut restart = Command::new(&app.binary);
            p.configure(&mut restart);
            let rc = runtime::code(
                restart
                    .args(["app-server", "daemon", "restart"])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()?,
            );
            if rc != 0 {
                eprintln!("Signed in to account {name}, but the daemon restart failed.");
                return Ok(rc);
            }
        }
        Ok(0)
    })();
    let _lock = runtime::mutex(&app.locks, ".select.lock")?;
    if !signed_in
        && let Some(stamp) = created
        && identity(&p).ok() == Some(stamp)
    {
        let backup = archive(&p, &app.base, &format!("unfinished-{name}"))?;
        eprintln!(
            "Unfinished profile saved at {}. You can retry.",
            backup.display()
        );
    }
    probe::invalidate(app)?;
    drop(lease);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn natural_order() {
        let mut names = ["work10", "3", "21", "work2", "1"];
        names.sort_by(|a, b| natural(a, b));
        assert_eq!(names, ["1", "3", "21", "work2", "work10"]);
    }
}
