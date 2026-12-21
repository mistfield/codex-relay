//! Shared on-disk protocol for concurrent launchers. Keep existing windows visible on upgrade.
mod ranking;
pub use ranking::{LOW_SHORT, Preference};

use crate::{
    App,
    probe::Row,
    profiles::Profile,
    runtime::{self, now},
};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    env, fs,
    path::{Path, PathBuf},
    process::{self, Command},
    time::Duration,
};

pub type Busy = HashMap<String, String>;
pub struct Lease {
    path: PathBuf,
    auto_no_sleep: bool,
}
impl Lease {
    pub fn new(locks: &Path, auto_no_sleep: bool) -> Self {
        Self {
            path: locks.join(format!("{}.json", process::id())),
            auto_no_sleep,
        }
    }
    pub fn publish(&self, mut data: Value) -> Result<()> {
        data["pid"] = json!(process::id());
        data["updated_at"] = json!(now());
        // A waiting handoff retains its protection. A new window still
        // waiting for its first profile has never acquired it.
        let active =
            data["account"].as_str().is_some_and(|s| !s.is_empty()) || data["power_active"] == true;
        data["power_active"] = json!(self.auto_no_sleep && active);
        runtime::write_private(&self.path, serde_json::to_vec(&data)?)
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        let _ = runtime::remove(&self.path);
    }
}

#[derive(Default, Clone, Debug)]
pub struct Entry {
    pub pid: i32,
    pub account: String,
    pub cwd: PathBuf,
    pub session: String,
    pub source: String,
    pub requested: String,
    pub operation: String,
    pub updated: f64,
    pub queued: f64,
    pub pinned: String,
    pub preferred: String,
    pub long_history: bool,
    pub reserved: String,
    pub power: Option<bool>,
    pub rollout: PathBuf,
}
fn read_entry(path: &Path) -> Option<Entry> {
    let data: Value = serde_json::from_slice(&runtime::read_small(path, 512 * 1024).ok()?).ok()?;
    let s = |k: &str| data[k].as_str().unwrap_or("").to_owned();
    let number = |k: &str| {
        data[k]
            .as_f64()
            .or_else(|| s(k).parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or(0.)
    };
    let pid = data["pid"]
        .as_i64()
        .and_then(|n| i32::try_from(n).ok())
        .or_else(|| s("pid").parse().ok())?;
    let updated = number("updated_at");
    let queued = number("queued_at");
    Some(Entry {
        pid,
        account: s("account"),
        cwd: s("cwd").into(),
        session: s("session_id"),
        source: s("source_session_id"),
        requested: s("requested_session_id"),
        operation: s("operation"),
        updated,
        queued: if queued > 0. { queued } else { updated },
        pinned: s("pinned_account"),
        preferred: s("preferred_account"),
        long_history: data["long_history"] == true,
        reserved: s("reserved_account"),
        // Active clients before 1.3.3 did not publish this field.
        power: data["power_active"].as_bool(),
        rollout: s("rollout_path").into(),
    })
}
pub fn entries(dir: &Path, prune: bool) -> Vec<Entry> {
    let mut out = vec![];
    let Ok(files) = fs::read_dir(dir) else {
        return out;
    };
    for file in files.flatten() {
        let name = file.file_name();
        let Some(filename) = name
            .to_str()
            .filter(|s| !s.starts_with('.') && s.ends_with(".json"))
        else {
            continue;
        };
        let Some(entry) = read_entry(&file.path()) else {
            continue;
        };
        if entry.pid == process::id() as i32 {
            continue;
        }
        if runtime::pid_alive(entry.pid) {
            out.push(entry);
        } else if prune && filename == format!("{}.json", entry.pid) {
            let _ = fs::remove_file(file.path());
        }
    }
    out
}
pub fn open(entries: &[Entry]) -> HashSet<String> {
    entries
        .iter()
        .flat_map(|e| [&e.session, &e.source, &e.requested])
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .collect()
}
pub fn poll_secs() -> u64 {
    env::var("CODEX_RELAY_WAIT_POLL_SEC")
        .ok()
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(120)
        .clamp(1, 3600) as u64
}
pub fn ahead(entries: &[Entry], queued: f64) -> Vec<&Entry> {
    let ts = now();
    let max_age = (poll_secs() as f64 * 2.5).max(180.);
    let mut ahead: Vec<_> = entries
        .iter()
        .filter(|e| {
            e.account.is_empty()
                && e.operation.is_empty()
                && (e.updated <= 0. || ts - e.updated <= max_age)
                && (e.queued, e.pid) < (queued, process::id() as i32)
        })
        .collect();
    ahead.sort_by(|a, b| a.queued.total_cmp(&b.queued).then(a.pid.cmp(&b.pid)));
    ahead
}
fn project(app: &App, cwd: &Path) -> String {
    if cwd.as_os_str().is_empty() {
        return String::new();
    }
    app.config
        .label(cwd)
        .chars()
        .filter(|c| c.is_alphanumeric() || "_.~-".contains(*c))
        .take(14)
        .collect()
}
/// Only interactive codex processes count. A detached app-server may keep SQLite open.
fn external(app: &App, catalog: &[Profile]) -> Result<Busy> {
    let homes: HashMap<_, _> = catalog
        .iter()
        .map(|p| {
            (
                p.dir.canonicalize().unwrap_or_else(|_| p.dir.clone()),
                p.name.clone(),
            )
        })
        .collect();
    let uid = unsafe { libc::getuid() }.to_string();
    let (code, data) = runtime::capture(
        Command::new("/usr/sbin/lsof").args(["-nP", "-a", "-c", "/^codex$/", "-u", &uid, "-Fpfn"]),
        Duration::from_millis(1500),
    )?;
    if code > 1 {
        bail!("Unexpected lsof exit status")
    }
    let mut active = Busy::new();
    for block in data.split("\np") {
        let mut fd = "";
        let mut tty = false;
        let mut cwd = Path::new("");
        let mut profile = None;
        for line in block.lines() {
            if let Some(s) = line.strip_prefix('f') {
                fd = s;
                continue;
            }
            let Some(name) = line.strip_prefix('n') else {
                continue;
            };
            if fd == "cwd" {
                cwd = Path::new(name);
            }
            if matches!(fd, "0" | "1") && name.starts_with("/dev/tty") {
                tty = true;
            }
            if let Some((root, rest)) = name.rsplit_once("/tmp/arg0-")
                && rest.contains("/codex-arg0")
                && rest.ends_with("/.lock")
            {
                profile = homes.get(Path::new(root)).or(profile);
            } else if let Some((root, rest)) = name.rsplit_once("/logs_")
                && rest
                    .strip_suffix(".sqlite")
                    .is_some_and(crate::config::digits)
            {
                profile = homes.get(Path::new(root)).or(profile);
            }
        }
        if tty && let Some(name) = profile {
            active.insert(name.clone(), project(app, cwd));
        }
    }
    Ok(active)
}
pub fn outside(app: &App, catalog: &[Profile], required: bool) -> Result<Busy> {
    if catalog.is_empty() {
        return Ok(Busy::new());
    }
    match external(app, catalog) {
        Err(_) if !required => Ok(Busy::new()),
        other => other.context("Could not check open terminal windows. Try again."),
    }
}
pub fn occupancy(
    app: &App,
    catalog: &[Profile],
    entries: &[Entry],
    external: &Busy,
) -> (Busy, String) {
    let mut busy = external.clone();
    let mut current = String::new();
    let thread = env::var("CODEX_THREAD_ID")
        .ok()
        .filter(|id| !id.is_empty())
        .or_else(|| env::var("CODEX_SESSION_ID").ok())
        .unwrap_or_default();
    for e in entries.iter().filter(|e| !e.account.is_empty()) {
        busy.insert(e.account.clone(), project(app, &e.cwd));
        if !thread.is_empty() && e.session == thread {
            current = e.account.clone();
        }
    }
    let home = env::var_os("CODEX_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| (!thread.is_empty()).then(|| runtime::home().join(".codex")));
    if current.is_empty()
        && let Some(dir) = home
    {
        let path = dir.canonicalize().unwrap_or(dir);
        if let Some(p) = catalog
            .iter()
            .find(|p| p.dir == path || p.dir.canonicalize().is_ok_and(|d| d == path))
        {
            current = p.name.clone();
        }
    }
    if !current.is_empty() && !thread.is_empty() {
        busy.entry(current.clone()).or_default();
    }
    (busy, current)
}

#[derive(Debug, Default)]
pub struct Availability {
    pub busy: Busy,
    pub current: String,
    pub reserved: HashSet<String>,
    pub pending_reservations: usize,
    pub ready: Vec<String>,
}
pub fn available(
    rows: &[Row],
    occupancy: (Busy, String),
    waiting: &[&Entry],
    excluded: &HashSet<String>,
    preference: Preference<'_>,
) -> Availability {
    let (busy, current) = occupancy;
    let mut omit: HashSet<_> = busy.keys().chain(excluded.iter()).cloned().collect();
    let ts = now();
    let mut reserved = HashSet::new();
    let mut pending_reservations = 0;
    for entry in waiting {
        // Each earlier window gets the account it could actually use. A
        // waiting long transfer must not take the last 4% from a short chat.
        let earlier = Preference {
            pin: &entry.pinned,
            preferred: &entry.preferred,
            transfer: !entry.requested.is_empty(),
            long_history: entry.long_history,
        };
        if let Some(row) = earlier.ranked(rows, &omit, ts).first() {
            omit.insert(row.name().to_owned());
            reserved.insert(row.name().to_owned());
        } else if !entry.reserved.is_empty() {
            // A forecast reserves a future reset, not the unused balance.
            reserved.insert(entry.reserved.clone());
        } else if entry.pinned.is_empty() {
            // A newly queued window may still be checking its first forecast.
            pending_reservations += 1;
        }
    }
    let ready = preference
        .ranked(rows, &omit, ts)
        .into_iter()
        .map(|r| r.name().to_owned())
        .collect();
    Availability {
        busy,
        current,
        reserved,
        pending_reservations,
        ready,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::sample;
    #[test]
    fn queue_order_respects_pins() {
        let rows = [
            sample("1", 0., 0.),
            sample("2", 0., 0.),
            sample("3", 0., 0.),
        ];
        let waiting = [
            Entry {
                pid: 15,
                queued: 2.,
                pinned: "3".into(),
                ..Default::default()
            },
            Entry {
                pid: 16,
                queued: 1.,
                ..Default::default()
            },
        ];
        let a = available(
            &rows,
            Default::default(),
            &ahead(&waiting, 3.),
            &HashSet::new(),
            Preference::default(),
        );
        assert_eq!(a.ready, ["2"]);
        assert!(a.reserved.contains("1") && a.reserved.contains("3"));
    }
    #[test]
    fn ranking_handles_missing_and_busy() {
        let mut rows = vec![
            sample("8", 0., 11.),
            sample("3", 99., 5.),
            sample("2", 15., 8.),
            sample("7", 100., 16.),
        ];
        rows[2].primary.as_mut().unwrap().resets_at = Some(123.);
        assert_eq!(
            available(
                &rows,
                Default::default(),
                &[],
                &HashSet::new(),
                Preference::default()
            )
            .ready,
            ["2", "8", "3"]
        );
        let mut busy = Busy::new();
        busy.insert("8".into(), "web".into());
        assert_eq!(
            available(
                &rows,
                (busy, String::new()),
                &[],
                &HashSet::from(["2".into()]),
                Preference::default(),
            )
            .ready,
            ["3"]
        );
    }
}
