//! Query the official CLI over newline-delimited JSON-RPC. Never read auth files.
use crate::{
    App,
    profiles::Profile,
    runtime::{self, Helper, now},
};
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    io::{Read, Write},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::Path,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum State {
    Ok,
    #[serde(rename = "5H LIMIT")]
    HourLimit,
    #[serde(rename = "WEEK LIMIT")]
    WeekLimit,
    Limit,
    #[serde(rename = "NOT LOGGED IN")]
    Login,
    #[serde(rename = "API KEY")]
    Api,
    #[default]
    Unknown,
    Error,
    Timeout,
    Checking,
    Skipped,
}
impl State {
    pub fn limited(self) -> bool {
        matches!(self, Self::HourLimit | Self::WeekLimit | Self::Limit)
    }
    pub fn retry(self) -> bool {
        matches!(self, Self::Unknown | Self::Error | Self::Timeout)
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    pub used_percent: f64,
    pub resets_at: Option<f64>,
    pub window_duration_mins: Option<f64>,
}
impl Window {
    fn valid(&self) -> bool {
        (0.0..=100.0).contains(&self.used_percent)
            && [self.resets_at, self.window_duration_mins]
                .into_iter()
                .flatten()
                .all(|n| (0.0..=1e15).contains(&n))
    }
    pub fn reset(self) -> Option<f64> {
        self.resets_at.filter(|n| *n > 0. && *n < 253402214400.)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Row {
    #[serde(flatten)]
    pub profile: Profile,
    pub status: State,
    pub primary: Option<Window>,
    pub secondary: Option<Window>,
    #[serde(skip)]
    pub email: String,
    #[serde(skip)]
    pub plan: String,
}
impl Row {
    pub fn new(profile: Profile, status: State) -> Self {
        Self {
            profile,
            status,
            primary: None,
            secondary: None,
            email: String::new(),
            plan: "-".into(),
        }
    }
    pub fn name(&self) -> &str {
        &self.profile.name
    }
    pub fn verified(&self) -> bool {
        self.status == State::Ok
            && (self.primary.is_some() || self.secondary.is_some())
            && [self.primary, self.secondary]
                .iter()
                .flatten()
                .all(|w| w.valid() && w.used_percent < 100.)
    }
    pub fn reset(&self, local: f64, ts: f64) -> Option<f64> {
        let mut at = if local > ts { Some(local) } else { None };
        if !self.status.limited() && self.status != State::Ok {
            return at;
        }
        for (window, state) in [
            (self.primary, State::HourLimit),
            (self.secondary, State::WeekLimit),
        ] {
            if self.status == state || window.is_some_and(|w| w.used_percent >= 100.) {
                let when = window?.reset().filter(|n| *n > ts)?;
                at = Some(at.unwrap_or(0.).max(when));
            }
        }
        at
    }
}
pub fn cancelled(cancel: &AtomicBool) -> bool {
    cancel.load(Ordering::Relaxed) || runtime::signal() != 0
}

fn rpc(
    binary: &Path,
    profile: &Profile,
    quick: bool,
    cancel: &AtomicBool,
) -> Result<(Value, Value)> {
    let mut cmd = Command::new(binary);
    profile.configure(&mut cmd);
    let mut child = Helper(
        cmd.args(["app-server", "--stdio"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let mut input = child.0.stdin.take().unwrap();
    let mut output = child.0.stdout.take().unwrap();
    let mut send = |msg: Value| -> Result<()> {
        writeln!(input, "{msg}")?;
        Ok(())
    };
    send(
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"clientInfo":{"name":"codex-acc-ls","version":env!("CARGO_PKG_VERSION")}}}),
    )?;
    let deadline = Instant::now() + Duration::from_secs(if quick { 5 } else { 12 });
    let mut initialized = false;
    let mut acc = None;
    let mut limits = None;
    let mut pending = Vec::new();
    let mut buf = [0u8; 32768];
    while Instant::now() < deadline && !cancelled(cancel) {
        if !runtime::ready(output.as_raw_fd(), Duration::from_millis(50))? {
            continue;
        }
        let n = output.read(&mut buf)?;
        ensure!(n > 0, "Closed connection");
        pending.extend_from_slice(&buf[..n]);
        let mut start = 0;
        while let Some(i) = pending[start..].iter().position(|&b| b == b'\n') {
            let part = &pending[start..start + i];
            start += i + 1;
            let Ok(msg) = serde_json::from_slice::<Value>(part) else {
                continue;
            };
            match msg["id"].as_i64() {
                Some(1) if !initialized => {
                    ensure!(msg["error"].is_null(), "Initialization failed");
                    initialized = true;
                    send(json!({"jsonrpc":"2.0","method":"initialized"}))?;
                    send(
                        json!({"jsonrpc":"2.0","id":2,"method":"account/read","params":{"refreshToken":false}}),
                    )?;
                    send(
                        json!({"jsonrpc":"2.0","id":3,"method":"account/rateLimits/read","params":{"excludeResetCreditDetails":true}}),
                    )?;
                }
                Some(2) if initialized => acc = Some(msg),
                Some(3) if initialized => limits = Some(msg),
                _ => {}
            }
            if acc.is_some() && limits.is_some() {
                return Ok((acc.take().unwrap(), limits.take().unwrap()));
            }
        }
        pending.drain(..start);
        ensure!(pending.len() < 8 * 1024 * 1024, "Oversized reply");
    }
    bail!("timeout")
}
fn decode(profile: Profile, account: &Value, limits: &Value) -> Row {
    let mut row = Row::new(profile, State::Unknown);
    let acc = &account["result"]["account"];
    let result = &limits["result"];
    let err = &limits["error"];
    if !account["error"].is_null() {
        row.status = State::Error;
        return row;
    }
    if acc.is_null() && (!err.is_null() || account["result"].get("account").is_some()) {
        row.status = State::Login;
        return row;
    }
    if !acc.is_object() {
        return row;
    }
    row.email = acc["email"].as_str().unwrap_or("").into();
    row.plan = acc["planType"].as_str().unwrap_or("-").into();
    if acc["type"] == "apiKey" {
        row.plan = "api".into();
        row.status = State::Api;
        return row;
    }
    if !err.is_null() {
        let msg = err["message"].as_str().unwrap_or("").to_lowercase();
        row.status = if msg.contains("auth") || msg.contains("login") {
            State::Login
        } else if msg.contains("timeout") || msg.contains("timed out") {
            State::Timeout
        } else {
            State::Error
        };
        return row;
    }
    let denied = match result.get("ordinaryUsageAllowed") {
        Some(Value::Bool(allowed)) => !allowed,
        None | Some(Value::Null) => false,
        Some(_) => return row,
    };
    let data = &result["rateLimits"];
    if let Some(plan) = data["planType"].as_str() {
        row.plan = plan.to_owned();
    }
    let windows = |key: &str| serde_json::from_value::<Option<Window>>(data[key].clone());
    if let (Ok(p), Ok(s)) = (windows("primary"), windows("secondary"))
        && (p.is_some() || s.is_some())
        && [p, s].into_iter().flatten().all(|w| w.valid())
    {
        row.primary = p;
        row.secondary = s;
        row.status = if s.is_some_and(|w| w.used_percent >= 100.) {
            State::WeekLimit
        } else if p.is_some_and(|w| w.used_percent >= 100.) {
            State::HourLimit
        } else if denied {
            State::Limit
        } else {
            State::Ok
        };
    } else if denied {
        row.status = State::Limit
    }
    row
}
pub fn inspect(binary: &Path, profile: &Profile, quick: bool, cancel: &AtomicBool) -> Row {
    let mut row = Row::new(profile.clone(), State::Unknown);
    for wait in [0, 500, 1100] {
        if wait != 0 {
            if quick {
                break;
            }
            let until = Instant::now() + Duration::from_millis(wait);
            while !cancelled(cancel) && Instant::now() < until {
                thread::sleep(Duration::from_millis(30));
            }
        }
        if cancelled(cancel) {
            break;
        }
        match rpc(binary, profile, quick, cancel) {
            Ok((a, l)) => {
                row = decode(profile.clone(), &a, &l);
                let msg = l["error"]["message"].as_str().unwrap_or("").to_lowercase();
                if ![
                    "failed to fetch",
                    "error sending request",
                    "timeout",
                    "timed out",
                ]
                .iter()
                .any(|pat| msg.contains(pat))
                {
                    break;
                }
            }
            Err(e) => {
                row.status = if e.to_string() == "timeout" {
                    State::Timeout
                } else {
                    State::Error
                }
            }
        }
    }
    row
}

type Signature = (String, std::path::PathBuf, Option<u64>, Option<u64>);
#[derive(Serialize, Deserialize, PartialEq, Eq, Debug)]
pub struct Inventory {
    inventory: Vec<Signature>,
    generation: i64,
}
impl Inventory {
    pub fn get(app: &App, catalog: &[Profile]) -> Self {
        let inventory = catalog
            .iter()
            .map(|p| {
                let m = p.dir.symlink_metadata().ok();
                (
                    p.name.clone(),
                    p.dir.clone(),
                    m.as_ref().map(MetadataExt::dev),
                    m.as_ref().map(MetadataExt::ino),
                )
            })
            .collect();
        let generation = fs::metadata(app.base.join(".relay-cache/generation"))
            .map(|m| {
                m.mtime()
                    .saturating_mul(1_000_000_000)
                    .saturating_add(m.mtime_nsec())
            })
            .unwrap_or(0);
        Self {
            inventory,
            generation,
        }
    }
    pub fn changed(&self, app: &App) -> bool {
        app.catalog()
            .map_or(true, |catalog| Self::get(app, &catalog) != *self)
    }
}

#[derive(Serialize, Deserialize)]
struct Cache {
    ts: f64,
    #[serde(flatten)]
    source: Inventory,
    results: Vec<Row>,
}
pub fn hints(app: &App, catalog: &[Profile], inventory: &Inventory) -> Option<Vec<Row>> {
    let bytes = runtime::read_small(
        &app.base.join(".relay-cache/profiles.json"),
        4 * 1024 * 1024,
    )
    .ok()?;
    let cache: Cache = serde_json::from_slice(&bytes).ok()?;
    if !(0.0..=120.0).contains(&(now() - cache.ts))
        || cache.source != *inventory
        || cache.results.len() != catalog.len()
        || cache
            .results
            .iter()
            .zip(catalog)
            .any(|(r, p)| r.profile != *p)
    {
        return None;
    }
    Some(cache.results)
}
pub fn invalidate(app: &App) -> Result<()> {
    let folder = app.base.join(".relay-cache");
    runtime::write_private(&folder.join("generation"), now().to_string())?;
    runtime::remove(&folder.join("profiles.json"))?;
    Ok(())
}
fn cache(app: &App, inventory: &Inventory, rows: &[Row]) -> Result<()> {
    if rows.is_empty() || inventory.changed(app) {
        return Ok(());
    }
    let mut safe = rows.to_vec();
    for row in &mut safe {
        if row.status.retry() {
            row.status = State::Unknown;
        }
    }
    let bytes = serde_json::to_vec(
        &json!({"ts":now(),"inventory":inventory.inventory,"generation":inventory.generation,"results":safe}),
    )?;
    runtime::write_private(&app.base.join(".relay-cache/profiles.json"), bytes)
}

/// Keep terminal I/O on the caller's thread. The worker pool only sends complete rows.
pub fn refresh(
    binary: &Path,
    rows: &mut [Row],
    indices: &[usize],
    quick: bool,
    cancel: &AtomicBool,
    mut progress: impl FnMut(&[Row]),
) {
    let cursor = AtomicUsize::new(0);
    let jobs: Vec<_> = indices
        .iter()
        .map(|&i| (i, rows[i].profile.clone()))
        .collect();
    thread::scope(|scope| {
        let (tx, rx) = mpsc::channel();
        for _ in 0..jobs.len().min(3) {
            let (jobs, cursor, tx) = (&jobs, &cursor, tx.clone());
            scope.spawn(move || {
                while !cancelled(cancel) {
                    let Some((i, p)) = jobs.get(cursor.fetch_add(1, Ordering::Relaxed)) else {
                        break;
                    };
                    if tx.send((*i, inspect(binary, p, quick, cancel))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        for (i, row) in rx {
            rows[i] = row;
            if !cancelled(cancel) && rows.iter().any(|r| r.status == State::Checking) {
                progress(rows);
            }
        }
    });
}
pub fn collect(
    app: &App,
    catalog: &[Profile],
    omit: &HashSet<String>,
    quick: bool,
    cancel: &AtomicBool,
    mut progress: impl FnMut(&[Row]),
) -> Vec<Row> {
    let stamp = Inventory::get(app, catalog);
    let mut rows: Vec<_> = catalog
        .iter()
        .map(|p| {
            Row::new(
                p.clone(),
                if omit.contains(&p.name) {
                    State::Skipped
                } else {
                    State::Checking
                },
            )
        })
        .collect();
    let indices: Vec<_> = (0..rows.len())
        .filter(|&i| rows[i].status == State::Checking)
        .collect();
    progress(&rows);
    refresh(&app.binary, &mut rows, &indices, quick, cancel, progress);
    if !cancelled(cancel) {
        let _ = cache(app, &stamp, &rows);
    }
    rows
}

#[cfg(test)]
pub fn sample(name: &str, used: f64, week: f64) -> Row {
    let p = Profile {
        name: name.into(),
        dir: format!("/fake/{name}").into(),
        is_default: name == "1",
    };
    decode(
        p,
        &json!({"result":{"account":{"email":"never-cache@example.org","planType":"standard"}}}),
        &json!({"result":{"rateLimits":{"primary":{"usedPercent":used},"secondary":{"usedPercent":week}}}}),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_data_never_admits_a_client() {
        let profile = sample("1", 0., 0.).profile;
        for val in [
            json!({}),
            json!(null),
            json!({"usedPercent":true}),
            json!({"usedPercent":-1}),
            json!({"usedPercent":1,"resetsAt":-2}),
            json!({"usedPercent":"1"}),
        ] {
            let r = decode(
                profile.clone(),
                &json!({"result":{"account":{}}}),
                &json!({"result":{"rateLimits":{"primary":val}}}),
            );
            assert!(!r.verified());
        }
        let mut r = sample("1", 14., 22.);
        assert!(r.verified());
        let safe = serde_json::to_string(&r).unwrap();
        assert!(
            !safe.contains("never-cache") && !safe.contains("email") && !safe.contains("standard")
        );
        r.primary = None;
        assert!(r.verified());
        r.secondary = None;
        assert!(!r.verified());
    }
    #[test]
    fn reject_contradictory_or_malformed_replies() {
        let profile = sample("1", 0., 0.).profile;
        let mut account = json!({"result":{"account":{"type":"chatgpt"}}});
        let mut limits = json!({"result":{"rateLimits":{"primary":{"usedPercent":8}}}});
        assert!(decode(profile.clone(), &account, &limits).verified());
        limits["result"]["ordinaryUsageAllowed"] = json!("false");
        assert!(!decode(profile.clone(), &account, &limits).verified());
        limits["result"]["ordinaryUsageAllowed"] = json!(true);
        account["error"] = json!({"message":"unavailable"});
        assert!(!decode(profile, &account, &limits).verified());
    }
    #[test]
    fn both_windows_must_clear() {
        let mut r = sample("2", 100., 100.);
        r.primary.as_mut().unwrap().resets_at = Some(150.);
        assert_eq!(r.reset(0., 10.), None);
        r.secondary.as_mut().unwrap().resets_at = Some(300.);
        assert_eq!(r.reset(0., 10.), Some(300.));
        assert_eq!(r.reset(400., 10.), Some(400.));
    }
}
