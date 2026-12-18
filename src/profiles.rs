//! Local profiles and reversible operations. Authentication stays in the Codex CLI.
use crate::{
    App,
    activity::{self, Lease},
    config, probe,
    runtime::{self, home, private_dir},
    ui,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    cmp::Ordering,
    fs,
    io::{self, Write},
    os::unix::fs::{self as unix, DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    #[serde(rename = "profile_dir")]
    pub dir: PathBuf,
    pub is_default: bool,
}
impl Profile {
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
        let first = self.resolve("1")?;
        let mut list = Vec::new();
        if !first.dir.is_symlink() {
            list.push(first);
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
  codex resume             Browse this project's conversations
  codex resume <ID>        Open a specific conversation
  codex 2                  Start with account 2
  codex <project>          Start in a configured project folder
  codex --demo             Preview the terminal status offline
  codex --relay-version    Show the installed Relay version

A ready account is selected automatically. If none is ready, press y to wait
or Enter to exit. Project shortcuts live in ~/.config/codex-relay/config.json.

Accounts
  codex acc list           Show limits and open windows
  codex acc add <name>     Create a local profile and sign in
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

pub fn manage(app: &mut App, args: &[String]) -> Result<i32> {
    let action = args.first().map_or("help", String::as_str);
    if matches!(action, "help" | "-h" | "--help") {
        println!("{HELP}");
        return Ok(0);
    }
    let mut rest = &args[1..];
    if action == "list" {
        if matches!(rest.first().map(String::as_str), Some("--accounts-dir")) && rest.len() >= 2 {
            app.base = runtime::resolve(Path::new(&rest[1]), &std::env::current_dir()?);
            app.locks = app.base.join(".relay-locks");
            rest = &rest[2..];
        }
        if rest.len() == 1 && matches!(&*rest[0], "-h" | "--help") {
            println!(
                "usage: codex acc list [-h]\n\nBrowse limits and open sessions.\nTab switches views. Enter opens details. Press w for reset dates, r to refresh and q to quit."
            );
            return Ok(0);
        }
        if !rest.is_empty() {
            invalid!("usage: codex acc list [-h]")
        }
        return ui::accounts::show(app);
    }
    if !matches!(action, "add" | "rm" | "login") {
        invalid!("Unknown account command '{action}'. Run codex acc help.")
    }
    let force =
        action == "rm" && matches!(rest.first().map(String::as_str), Some("-f" | "--force"));
    if force {
        rest = &rest[1..];
    }
    if rest.is_empty() || action == "rm" && rest.len() != 1 {
        invalid!("Usage: codex acc {action} <name>")
    }
    let p = app.resolve(&rest[0])?;
    let name = &p.name;
    if p.is_default && action != "login" {
        invalid!("Account 1 is the default profile. Use codex acc login 1 to sign in.")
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
        if activity::occupancy(app, std::slice::from_ref(&p), &locks, active)
            .0
            .contains_key(name)
        {
            invalid!("Account {name} is busy. Close its window first.")
        }
        Ok(())
    };
    let mut original = None;
    if action == "rm" && !force {
        check(&external()?)?;
        original = Some(identity(&p)?);
        print!("Archive profile {name} and its local history? [y/N] ");
        io::stdout().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            println!("Cancelled.");
            return Ok(0);
        }
    }
    let active = external()?;
    let lease = Lease::new(&app.locks);
    {
        let _lock = runtime::mutex(&app.locks, ".select.lock")?;
        runtime::check()?;
        check(&active)?;
        if action == "rm" {
            if let Some(old) = original
                && old != identity(&p)?
            {
                invalid!("The profile changed during confirmation. Try again.")
            }
            probe::invalidate(app)?;
            let dest = archive(&p, &app.base, name)?;
            println!("Archived profile {name} at {}", dest.display());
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
        let rc = runtime::code(
            cmd.arg("login")
                .args(&rest[1..])
                .status()
                .context("Could not launch Codex login")?,
        );
        if rc != 0 {
            eprintln!("Sign-in failed for account {name}.");
            return Ok(rc);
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
